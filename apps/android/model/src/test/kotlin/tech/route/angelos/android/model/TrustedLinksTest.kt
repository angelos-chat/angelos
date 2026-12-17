package tech.route.angelos.android.model

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Links from a chat ask before they open unless their site is trusted; core decides the site. */
class TrustedLinksTest {
    private val opened = mutableListOf<String>()

    private fun TrustedLinks.tap(url: String): Boolean = request(url) { opened += url }

    @Test
    fun anUntrustedLinkAsksAndOpensNothing() {
        val links = TrustedLinks(InMemoryPreferences())
        assertTrue(links.tap("https://www.Docs.Example.com/a?b=1"))
        assertTrue("Nothing opens before the user says so", opened.isEmpty())
        val pending = links.pending.value!!
        assertEquals("https://www.Docs.Example.com/a?b=1", pending.url)
        assertEquals("docs.example.com", pending.site)

        // Cancel (or Copy link): the dialog closes and nothing opens.
        links.dismissPending()
        assertNull(links.pending.value)
        assertTrue(opened.isEmpty())

        // Open: this once; the next tap asks again.
        links.tap("https://example.com/b")
        links.openPending()
        assertEquals(listOf("https://example.com/b"), opened)
        assertNull(links.pending.value)
        assertTrue(links.sites.value.isEmpty())
        links.tap("https://example.com/b")
        assertEquals("https://example.com/b", links.pending.value?.url)
        assertEquals(1, opened.size)
    }

    @Test
    fun aTrustedLinkOpensAtOnce() {
        val links = TrustedLinks(InMemoryPreferences())
        links.trust("example.com")
        assertTrue(links.tap("https://docs.example.com/x"))
        assertTrue(links.tap("http://example.com/"))
        assertNull(links.pending.value)
        assertEquals(listOf("https://docs.example.com/x", "http://example.com/"), opened)
        // Not a subdomain: still asks.
        links.tap("https://badexample.com/")
        assertEquals("https://badexample.com/", links.pending.value?.url)
        assertEquals(2, opened.size)
    }

    @Test
    fun alwaysOpenTrustsTheSiteAndItIsKept() {
        val preferences = InMemoryPreferences()
        val links = TrustedLinks(preferences)
        links.tap("https://www.example.com/a")
        links.trustPending()
        assertEquals(listOf("https://www.example.com/a"), opened)
        assertNull(links.pending.value)
        assertEquals(listOf("example.com"), links.sites.value)
        assertEquals(setOf("example.com"), preferences.trustedLinkSites())

        // The list outlives the model: a new one reads it back, sorted.
        links.trust("alpha.org")
        val reopened = TrustedLinks(preferences)
        assertEquals(listOf("alpha.org", "example.com"), reopened.sites.value)
        reopened.tap("https://docs.example.com/b")
        assertNull(reopened.pending.value)
        assertEquals(2, opened.size)
    }

    @Test
    fun removingASiteMakesItsLinksAskAgain() {
        val preferences = InMemoryPreferences()
        val links = TrustedLinks(preferences)
        links.trust("example.com")
        links.trust("example.com")
        assertEquals(listOf("example.com"), links.sites.value)

        links.remove("example.com")
        assertTrue(links.sites.value.isEmpty())
        assertTrue(preferences.trustedLinkSites().isEmpty())
        links.tap("https://example.com/a")
        assertEquals("https://example.com/a", links.pending.value?.url)
        assertTrue(opened.isEmpty())
    }

    @Test
    fun aLinkThatIsNotASafeWebLinkNeverOpensOrAsks() {
        val links = TrustedLinks(InMemoryPreferences())
        links.trust("example.com")
        val unsafe = listOf(
            "https://user:pw@example.com/", "https://user@example.com/", "file:///etc/passwd", "javascript:alert(1)", "example.com",
        )
        for (url in unsafe) {
            assertFalse(url, links.tap(url))
        }
        assertNull(links.pending.value)
        assertTrue(opened.isEmpty())
    }
}
