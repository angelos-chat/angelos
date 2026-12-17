package tech.route.angelos.android.model

import tech.route.angelos.android.core.linkIsTrusted
import tech.route.angelos.android.core.linkSite
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** A link that waits on the "Open link?" dialog: [url] goes to [site]; [open] opens it where the tap meant to. */
class PendingLink(val url: String, val site: String, internal val open: () -> Unit)

/**
 * Links in what a gateway sent (a reply's Markdown, a message file that is a web address) ask
 * before they open, on every gateway, unless their site is trusted. Core says what a link's site
 * is and whether the list covers it ([linkSite], [linkIsTrusted]); the list is kept on this device
 * ([Preferences.trustedLinkSites]).
 */
class TrustedLinks(private val preferences: Preferences) {
    private val _sites = MutableStateFlow(preferences.trustedLinkSites().sorted())

    /** The trusted sites, sorted. */
    val sites: StateFlow<List<String>> = _sites.asStateFlow()

    private val _pending = MutableStateFlow<PendingLink?>(null)

    /** The link the dialog asks about, or `null`. */
    val pending: StateFlow<PendingLink?> = _pending.asStateFlow()

    /**
     * A tap on [url]: [open] runs now when its site is trusted, else the dialog asks first. `false`
     * (and nothing happens) when [url] is not an `http`/`https` link with a host and no user name or
     * password.
     */
    fun request(url: String, open: () -> Unit): Boolean {
        val site = linkSite(url) ?: return false
        if (linkIsTrusted(url, _sites.value)) open() else _pending.value = PendingLink(url, site, open)
        return true
    }

    /** "Open": opens the waiting link this once. */
    fun openPending() {
        val link = _pending.value ?: return
        _pending.value = null
        link.open()
    }

    /** "Always open links to <site>": trusts the waiting link's site, then opens it. */
    fun trustPending() {
        val link = _pending.value ?: return
        trust(link.site)
        openPending()
    }

    /** "Cancel", or "Copy link" once copied: the dialog closes and nothing opens. */
    fun dismissPending() {
        _pending.value = null
    }

    fun trust(site: String) {
        if (site.isBlank()) return
        save(_sites.value + site)
    }

    fun remove(site: String) {
        save(_sites.value - site)
    }

    private fun save(sites: Collection<String>) {
        val sorted = sites.toSortedSet().toList()
        if (sorted == _sites.value) return
        _sites.value = sorted
        preferences.setTrustedLinkSites(sorted.toSet())
    }
}
