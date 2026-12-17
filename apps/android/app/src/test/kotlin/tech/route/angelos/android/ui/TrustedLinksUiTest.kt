package tech.route.angelos.android.ui

import android.content.ClipboardManager
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.InMemoryPreferences
import tech.route.angelos.android.model.TrustedLinks
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class TrustedLinksUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val links = TrustedLinks(InMemoryPreferences())
    private val opened = mutableListOf<String>()
    private val notices = mutableListOf<String>()

    private fun show() {
        compose.runOnUiThread {
            compose.activity.setContentView(ComposeView(compose.activity).apply {
                setContent {
                    AngelosTheme {
                        Column {
                            TrustedSitesSection(links)
                            OpenLinkDialog(links, onNotice = { notices += it })
                        }
                    }
                }
            })
        }
        compose.waitForIdle()
    }

    private fun tap(url: String) {
        compose.runOnUiThread { links.request(url) { opened += url } }
        compose.waitForIdle()
    }

    private fun dialogShown() = compose.onAllNodesWithTag("open-link").fetchSemanticsNodes().isNotEmpty()

    @Test
    fun theDialogShowsWhereTheLinkGoesAndItsActionsInOrder() {
        show()
        compose.onNodeWithText("No trusted sites. Links ask before they open.").assertIsDisplayed()
        tap("https://www.example.test/a?b=1")
        compose.onNodeWithText("Open link?").assertIsDisplayed()
        compose.onNodeWithText("https://www.example.test/a?b=1").assertIsDisplayed()
        val tops = listOf("open-link-once", "open-link-always", "open-link-copy", "open-link-cancel")
            .map { compose.onNodeWithTag(it).getBoundsInRoot().top }
        assertEquals("Open, Always open, Copy link, Cancel, top to bottom", tops.sorted(), tops)
        compose.onNodeWithText("Always open links to example.test").assertIsDisplayed()

        // Cancel: nothing opens.
        compose.onNodeWithText("Cancel").performClick()
        compose.waitForIdle()
        assertTrue(!dialogShown() && opened.isEmpty())

        // Open: this once.
        tap("https://www.example.test/a?b=1")
        compose.onNodeWithText("Open").performClick()
        compose.waitForIdle()
        assertEquals(listOf("https://www.example.test/a?b=1"), opened)
        assertTrue(!dialogShown() && links.sites.value.isEmpty())
    }

    @Test
    fun copyLinkCopiesItAndOpensNothing() {
        show()
        tap("https://example.test/docs")
        compose.onNodeWithText("Copy link").performClick()
        compose.waitForIdle()
        val clipboard = compose.activity.getSystemService(ClipboardManager::class.java)
        assertEquals("https://example.test/docs", clipboard?.primaryClip?.getItemAt(0)?.text?.toString())
        assertEquals(listOf("Link copied."), notices)
        assertTrue(!dialogShown() && opened.isEmpty())
    }

    @Test
    fun alwaysOpenListsTheSiteInSettingsAndRemoveTakesItOff() {
        show()
        tap("https://docs.example.test/a")
        compose.onNodeWithText("Always open links to docs.example.test").performClick()
        compose.waitForIdle()
        assertEquals(listOf("https://docs.example.test/a"), opened)
        compose.onNodeWithText("docs.example.test").assertIsDisplayed()

        // Trusted: the next link opens without the dialog.
        tap("https://docs.example.test/b")
        assertTrue(!dialogShown())
        assertEquals(2, opened.size)

        compose.onNodeWithContentDescription("Remove docs.example.test").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("No trusted sites. Links ask before they open.").assertIsDisplayed()
        tap("https://docs.example.test/c")
        assertTrue(dialogShown())
        assertEquals(2, opened.size)
    }
}
