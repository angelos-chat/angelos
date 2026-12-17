package tech.route.angelos.android.platform

import android.content.Context

/**
 * The core's TLS on Android (`core/src/tls.rs`): rustls with `rustls-platform-verifier`, which asks
 * Android's own certificate verifier through JNI. It needs the JVM and the application context
 * once, before the first connection.
 */
object CoreTls {
    init {
        // JNI resolves `external` functions only in libraries loaded this way; JNA's own load of
        // the same library (the generated bindings) shares it.
        System.loadLibrary("hermes_core")
    }

    /** Throws `IllegalStateException` if the set-up fails. A repeated call keeps the first. */
    @JvmStatic
    external fun initialize(context: Context)
}
