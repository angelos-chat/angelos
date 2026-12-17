package tech.route.angelos.android.ui

import android.annotation.SuppressLint
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.RenderProcessGoneDetail
import android.webkit.ServiceWorkerClient
import android.webkit.ServiceWorkerController
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebStorage
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import tech.route.angelos.android.core.FsImage
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.PreviewNavigationDecision
import tech.route.angelos.android.core.PreviewOriginMode
import tech.route.angelos.android.core.isPreviewSyntheticUrl
import tech.route.angelos.android.core.previewContentType
import tech.route.angelos.android.core.previewFileCsp
import tech.route.angelos.android.core.previewFileRequestPath
import tech.route.angelos.android.core.previewFileRequestRelativePath
import tech.route.angelos.android.core.previewNavigationDecision
import tech.route.angelos.android.core.previewRequestAllowed
import tech.route.angelos.android.model.PreviewFileBinding
import java.io.ByteArrayInputStream
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withTimeout

internal const val PREVIEW_MAX_CONCURRENT_READS: Int = 8
internal const val PREVIEW_MAX_FILE_BYTES: Long = 16L * 1024 * 1024
internal const val PREVIEW_MAX_LOAD_BYTES: Long = 32L * 1024 * 1024
internal const val PREVIEW_FILE_READ_TIMEOUT_MS: Long = 30_000L

/** Atomic cumulative byte cap across entry HTML + subresources for one preview load (D2). */
internal class PreviewLoadBudget(private val limitBytes: Long = PREVIEW_MAX_LOAD_BYTES) {
    private val used = AtomicLong(0L)

    fun tryCharge(bytes: Long): Boolean {
        if (bytes < 0L) return false
        while (true) {
            val current = used.get()
            val next = current + bytes
            if (next < current || next > limitBytes) return false
            if (used.compareAndSet(current, next)) return true
        }
    }
}

/**
 * Intercepts Android `WebView` requests for a preview tab (D2):
 * - Every request under `*.angelos-preview.invalid` is answered natively (never returns `null`):
 *   only `GET`/`HEAD` (405 otherwise) matching this tab's own synthetic token and confined
 *   `PreviewRoot` (403 otherwise) are served from the gateway via [reader] on WebView's background
 *   thread, capped at 8 concurrent reads, 16 MB/file, and 32 MB/load.
 * - Every native response (200 and all 4xx/5xx errors) carries core's `Content-Security-Policy`,
 *   `X-Content-Type-Options: nosniff`, and `Cache-Control: no-store`, with generic error bodies
 *   that never leak gateway host paths, and bare `mimeType` + separate `encoding`.
 * - Non-synthetic URLs follow core's `previewRequestAllowed` (`https:` CDNs fall through with
 *   `null`, subject to the page CSP; everything else gets 403).
 */
internal class PreviewFileInterceptor(
    private val origin: String,
    private val bindingProvider: () -> PreviewFileBinding?,
    private val reader: suspend (PreviewFileBinding, String) -> FsImage,
    private val timeoutMs: Long = PREVIEW_FILE_READ_TIMEOUT_MS,
    maxConcurrentReads: Int = PREVIEW_MAX_CONCURRENT_READS,
    private val maxLoadBytes: Long = PREVIEW_MAX_LOAD_BYTES,
    private val maxFileBytes: Long = PREVIEW_MAX_FILE_BYTES,
    private val onLoadError: (isEntry: Boolean, message: String) -> Unit = { _, _ -> },
) {
    private val semaphore = Semaphore(maxConcurrentReads.coerceAtLeast(1))
    @Volatile
    private var budget = PreviewLoadBudget(maxLoadBytes)

    fun intercept(url: String, method: String, isMainFrame: Boolean): WebResourceResponse? {
        val upperMethod = method.ifBlank { "GET" }.uppercase()
        val isHead = upperMethod == "HEAD"

        if (isPreviewSyntheticUrl(url)) {
            if (upperMethod != "GET" && !isHead) {
                return errorResponse(405, "Method Not Allowed", "Method Not Allowed", isHead = false)
            }
            val binding = bindingProvider() ?: return if (isPreviewSyntheticUrl(origin) && url.startsWith("$origin/")) {
                errorResponse(503, "Service Unavailable", "Service Unavailable", isHead)
            } else {
                errorResponse(403, "Forbidden", "Forbidden", isHead)
            }
            val hostPath = previewFileRequestPath(
                root = binding.root,
                token = binding.token,
                mode = PreviewOriginMode.SYNTHETIC_HTTPS,
                url = url,
            ) ?: return errorResponse(403, "Forbidden", "Forbidden", isHead)
            val isEntry = hostPath == binding.entryPath
            if (binding.loadJob.isCancelled) {
                return errorResponse(503, "Service Unavailable", "Service Unavailable", isHead)
            }
            val loadBudget = if (isMainFrame && !isHead) PreviewLoadBudget(maxLoadBytes).also { budget = it } else budget
            return readConfinedFile(binding, hostPath, isEntry, isHead, loadBudget)
        }

        return if (previewRequestAllowed(origin, url, isMainFrame)) {
            null
        } else {
            errorResponse(403, "Forbidden", "Forbidden", isHead)
        }
    }

    private fun readConfinedFile(
        binding: PreviewFileBinding,
        hostPath: String,
        isEntry: Boolean,
        isHead: Boolean,
        loadBudget: PreviewLoadBudget,
    ): WebResourceResponse {
        // Runs directly on WebView's background IO thread (never Main); cancelling `binding.loadJob`
        // aborts semaphore waits and in-flight UniFFI reads immediately.
        return try {
            runBlocking(binding.loadJob) {
                withTimeout(timeoutMs) {
                    semaphore.withPermit {
                        val file = reader(binding, hostPath)
                        val size = file.data.size.toLong()
                        if (size > maxFileBytes) {
                            onLoadError(isEntry, "The file is larger than 16 MB.")
                            return@withPermit errorResponse(413, "Payload Too Large", "Payload Too Large", isHead)
                        }
                        if (!loadBudget.tryCharge(size)) {
                            onLoadError(isEntry, "Preview load exceeded the 32 MB total asset limit.")
                            return@withPermit errorResponse(413, "Payload Too Large", "Payload Too Large", isHead)
                        }
                        val contentType = previewContentType(hostPath, file.mimeType)
                        WebResourceResponse(
                            contentType.mimeType,
                            contentType.encoding,
                            200,
                            "OK",
                            securityHeaders(),
                            ByteArrayInputStream(if (isHead) ByteArray(0) else file.data),
                        )
                    }
                }
            }
        } catch (_: TimeoutCancellationException) {
            if (isEntry) onLoadError(true, "Timed out reading preview file.")
            errorResponse(504, "Gateway Timeout", "Gateway Timeout", isHead)
        } catch (_: CancellationException) {
            errorResponse(503, "Service Unavailable", "Service Unavailable", isHead)
        } catch (e: HermesException.Rpc) {
            val (code, reason) = when (e.code) {
                403L -> 403 to "Forbidden"
                404L -> 404 to "Not Found"
                413L -> 413 to "Payload Too Large"
                else -> 502 to "Bad Gateway"
            }
            if (isEntry || code == 413) {
                val message = if (code == 413) "The file is larger than 16 MB." else e.message.ifBlank { reason }
                onLoadError(isEntry, message)
            }
            errorResponse(code, reason, reason, isHead)
        } catch (e: HermesException.Unavailable) {
            onLoadError(isEntry, e.message.ifBlank { "Preview unavailable." })
            val isRestRefusal = e.message.contains("REST API", ignoreCase = true)
            if (isRestRefusal) {
                errorResponse(403, "Forbidden", "Forbidden", isHead)
            } else {
                errorResponse(503, "Service Unavailable", "Service Unavailable", isHead)
            }
        } catch (e: Exception) {
            if (isEntry) onLoadError(true, e.message ?: "Preview could not load.")
            errorResponse(502, "Bad Gateway", "Bad Gateway", isHead)
        }
    }

    companion object {
        internal fun securityHeaders(): Map<String, String> = mapOf(
            "Content-Security-Policy" to previewFileCsp(),
            "X-Content-Type-Options" to "nosniff",
            "Cache-Control" to "no-store",
        )

        internal fun errorResponse(
            statusCode: Int,
            reasonPhrase: String,
            body: String,
            isHead: Boolean,
        ): WebResourceResponse = WebResourceResponse(
            "text/plain",
            "utf-8",
            statusCode,
            reasonPhrase,
            securityHeaders(),
            ByteArrayInputStream(if (isHead) ByteArray(0) else body.toByteArray(Charsets.UTF_8)),
        )
    }
}

/** Lightweight history handle so the compact browser bar can invoke Back / Forward on the live WebView. */
@Stable
internal class PreviewWebViewController {
    internal var webView: WebView? = null
    var canGoBack by mutableStateOf(false)
        internal set
    var canGoForward by mutableStateOf(false)
        internal set

    fun goBack() {
        val view = webView ?: return
        if (view.canGoBack()) view.goBack()
    }

    fun goForward() {
        val view = webView ?: return
        if (view.canGoForward()) view.goForward()
    }

    internal fun syncHistory(view: WebView?) {
        canGoBack = view?.canGoBack() == true
        canGoForward = view?.canGoForward() == true
    }

    internal fun clear() {
        webView = null
        canGoBack = false
        canGoForward = false
    }
}

/**
 * Security-hardened Preview WebView (D2, N4, renderer-crash recovery):
 * - JavaScript enabled, **no** `addJavascriptInterface` bridge.
 * - File/content URI access, DB storage, cookies, popups, and mixed content disabled.
 * - DOM storage enabled (agent apps use `localStorage`), wiped on create and on close; Service
 *   Workers blocked via platform `ServiceWorkerController`.
 * - Synthetic `https://<token>.angelos-preview.invalid/...` file requests intercepted via
 *   [PreviewFileInterceptor]; cross-origin user taps handed off through `TrustedLinks`.
 * - `onRenderProcessGone` returns `true` and triggers "Preview stopped — Reload".
 */
@Composable
internal fun PreviewWebView(
    tabId: String,
    url: String,
    origin: String,
    reloadToken: Int,
    appActive: Boolean,
    controller: PreviewWebViewController,
    bindingProvider: () -> PreviewFileBinding?,
    fileReader: suspend (PreviewFileBinding, String) -> FsImage,
    onOpenInBrowser: (String) -> Unit,
    onPageFinished: (String) -> Unit,
    onLoadError: (isEntry: Boolean, message: String) -> Unit,
    onRenderProcessGone: () -> Unit,
    onDownloadBlocked: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var webViewRef by remember(tabId) { mutableStateOf<WebView?>(null) }
    val lastNavigatedUrl = remember(tabId) { arrayOfNulls<String>(1) }
    val interceptor = remember(tabId, origin, reloadToken, bindingProvider) {
        PreviewFileInterceptor(
            origin = origin,
            bindingProvider = bindingProvider,
            reader = fileReader,
            onLoadError = onLoadError,
        )
    }
    val client = remember(tabId, origin, interceptor) {
        PreviewWebViewClient(
            origin = origin,
            interceptor = interceptor,
            onOpenInBrowser = onOpenInBrowser,
            onPageFinished = { view, finishedUrl ->
                controller.syncHistory(view)
                if (finishedUrl != null) {
                    lastNavigatedUrl[0] = finishedUrl
                    onPageFinished(finishedUrl)
                }
            },
            onRenderProcessGone = {
                clearPreviewWebViewStorage(webViewRef)
                webViewRef = null
                controller.clear()
                onRenderProcessGone()
            },
        )
    }

    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle, webViewRef, appActive) {
        val view = webViewRef ?: return@DisposableEffect onDispose {}
        var isPaused: Boolean? = null
        fun setPaused(pause: Boolean) {
            if (isPaused == pause) return
            isPaused = pause
            if (pause) {
                view.onPause()
                view.pauseTimers()
            } else {
                view.onResume()
                view.resumeTimers()
            }
        }
        setPaused(!appActive || !lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_START, Lifecycle.Event.ON_RESUME -> setPaused(!appActive)
                Lifecycle.Event.ON_PAUSE, Lifecycle.Event.ON_STOP -> setPaused(true)
                else -> Unit
            }
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }

    DisposableEffect(tabId) {
        onDispose {
            clearPreviewWebViewStorage(webViewRef)
            webViewRef = null
            controller.clear()
        }
    }

    key(tabId) {
        AndroidView(
            factory = { context ->
                WebView(context).apply {
                    configurePreviewWebView(this)
                    setDownloadListener { _, _, _, _, _ -> onDownloadBlocked() }
                    webViewClient = client
                    tag = reloadToken to url
                    loadUrl(url)
                    webViewRef = this
                    controller.webView = this
                    controller.syncHistory(this)
                }
            },
            update = { view ->
                controller.webView = view
                view.webViewClient = client
                val request = reloadToken to url
                val previous = view.tag as? Pair<*, *>
                if (previous != request) {
                    view.tag = request
                    if (previous?.first != reloadToken || !isSameSyntheticFileTarget(lastNavigatedUrl[0], url, bindingProvider()?.token)) {
                        lastNavigatedUrl[0] = null
                        view.loadUrl(url)
                    }
                }
            },
            modifier = modifier.testTag("preview-webview"),
        )
    }
}

private fun isSameSyntheticFileTarget(navigatedUrl: String?, requestedUrl: String, token: String?): Boolean {
    if (navigatedUrl == null || !isPreviewSyntheticUrl(requestedUrl) || !isPreviewSyntheticUrl(navigatedUrl)) return false
    if ('?' in requestedUrl || '#' in requestedUrl) return navigatedUrl == requestedUrl
    if (token == null) return navigatedUrl.substringBefore('#').substringBefore('?') == requestedUrl
    val navRel = previewFileRequestRelativePath(token, PreviewOriginMode.SYNTHETIC_HTTPS, navigatedUrl)
    return navRel != null && navRel == previewFileRequestRelativePath(token, PreviewOriginMode.SYNTHETIC_HTTPS, requestedUrl)
}

@SuppressLint("SetJavaScriptEnabled")
@Suppress("DEPRECATION")
internal fun configurePreviewWebView(webView: WebView) {
    wipePreviewWebStorage(webView)
    blockPreviewServiceWorkers()
    webView.settings.apply {
        javaScriptEnabled = true
        allowFileAccess = false
        allowContentAccess = false
        allowFileAccessFromFileURLs = false
        allowUniversalAccessFromFileURLs = false
        databaseEnabled = false
        domStorageEnabled = true
        cacheMode = WebSettings.LOAD_NO_CACHE
        javaScriptCanOpenWindowsAutomatically = false
        setSupportMultipleWindows(false)
        mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
    }
    runCatching {
        val cookies = CookieManager.getInstance()
        cookies.setAcceptCookie(false)
        cookies.setAcceptThirdPartyCookies(webView, false)
    }
}

internal fun wipePreviewWebStorage(webView: WebView? = null) {
    webView?.let { view ->
        runCatching { view.clearCache(true) }
        runCatching { view.clearFormData() }
    }
    runCatching { WebStorage.getInstance().deleteAllData() }
    runCatching { CookieManager.getInstance().removeAllCookies(null) }
}

internal fun blockPreviewServiceWorkers() {
    runCatching {
        val sw = ServiceWorkerController.getInstance()
        sw.serviceWorkerWebSettings.apply {
            allowContentAccess = false
            allowFileAccess = false
            blockNetworkLoads = true
            cacheMode = WebSettings.LOAD_NO_CACHE
        }
        sw.setServiceWorkerClient(
            object : ServiceWorkerClient() {
                override fun shouldInterceptRequest(request: WebResourceRequest?): WebResourceResponse =
                    PreviewFileInterceptor.errorResponse(403, "Forbidden", "Forbidden", isHead = false)
            },
        )
    }
}

internal fun clearPreviewWebViewStorage(webView: WebView?) {
    webView?.let { view ->
        runCatching { view.stopLoading() }
        runCatching { view.clearHistory() }
        runCatching { view.clearCache(true) }
        runCatching { view.clearFormData() }
        runCatching { (view.parent as? ViewGroup)?.removeView(view) }
        runCatching { view.destroy() }
    }
    wipePreviewWebStorage(null)
}

internal class PreviewWebViewClient(
    private val origin: String,
    private val interceptor: PreviewFileInterceptor = PreviewFileInterceptor(
        origin = origin,
        bindingProvider = { null },
        reader = { _, _ -> throw HermesException.Unavailable("No file binding") },
    ),
    private val onOpenInBrowser: (String) -> Unit,
    private val onPageFinished: (WebView?, String?) -> Unit = { _, _ -> },
    private val onRenderProcessGone: () -> Unit = {},
) : WebViewClient() {

    override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
        val url = request?.url?.toString() ?: return true
        return when (val decision = previewNavigationDecision(origin, url, request.isForMainFrame, request.hasGesture())) {
            PreviewNavigationDecision.Allow -> false
            PreviewNavigationDecision.Block -> true
            is PreviewNavigationDecision.OpenInBrowser -> {
                onOpenInBrowser(decision.url)
                true
            }
        }
    }

    override fun shouldInterceptRequest(view: WebView?, request: WebResourceRequest?): WebResourceResponse? {
        val url = request?.url?.toString()
            ?: return PreviewFileInterceptor.errorResponse(403, "Forbidden", "Forbidden", isHead = false)
        val method = request.method ?: "GET"
        return interceptor.intercept(url, method, request.isForMainFrame)
    }

    override fun onPageFinished(view: WebView?, url: String?) {
        super.onPageFinished(view, url)
        onPageFinished.invoke(view, url)
    }

    override fun onRenderProcessGone(view: WebView?, detail: RenderProcessGoneDetail?): Boolean {
        onRenderProcessGone()
        return true
    }
}
