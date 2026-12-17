package tech.route.angelos.android.model

import tech.route.angelos.android.core.GitRepoStatus
import tech.route.angelos.android.core.ReviewFile
import kotlinx.coroutines.delay
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM port of `Batch9FilesGitShipTests.swift`: workspace text editing with stale-on-host detection
 * and confirmation, plus the Review ship bar (`ship-info`, `commit-context`, `commit`, `push`,
 * `create-pr`).
 */
class Batch9FilesGitShipTests {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun fileEditingRequiresConfirmationWritesThroughGatewayAndGuardsStaleHostContent() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            fake.textFiles["/srv/app/note.txt"] = "v1\n"

            rail.openFile(t, "/srv/app/note.txt", "/srv/app")
            assertTrue(rail.state.value.openFile!!.isEditable)

            rail.beginEditingOpenFile()
            assertTrue(rail.state.value.openFile!!.isEditing)
            assertEquals("v1\n", rail.state.value.openFile!!.draftText)

            // Saving opens a confirmation first and does not write prematurely.
            rail.requestSaveOpenFile("v2\n")
            val stalePending = requireNotNull(chat.pendingConfirmation.value)
            assertEquals(0, fake.calls("fsWriteText").size)

            // The gateway file changes on disk before confirm: abort the write and ask to reload.
            fake.textFiles["/srv/app/note.txt"] = "external\n"
            chat.confirm(stalePending)
            assertEquals(0, fake.calls("fsWriteText").size)
            assertTrue(rail.state.value.openFile!!.isEditing)
            assertTrue(rail.state.value.openFile!!.saveError!!.contains("Reload"))

            // Reload picks up the new host text, then edit -> confirm writes through the gateway.
            rail.reloadOpenFile()
            assertEquals("external\n", rail.state.value.openFile!!.loadedText)
            rail.beginEditingOpenFile()
            rail.requestSaveOpenFile("v3\n")
            chat.confirm(requireNotNull(chat.pendingConfirmation.value))

            assertEquals(1, fake.calls("fsWriteText").size)
            assertEquals("fsWriteText g1 /srv/app /srv/app/note.txt", fake.calls("fsWriteText").first())
            assertEquals("v3\n", fake.textFiles["/srv/app/note.txt"])
            assertFalse(rail.state.value.openFile!!.isEditing)
            assertEquals("v3\n", rail.state.value.openFile!!.loadedText)
        }
    }

    @Test
    fun truncatedFilesRemainReadOnlyAndDisconnectBlocksSave() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            fake.textFiles["/srv/app/big.log"] = "partial\n"
            fake.truncatedFiles += "/srv/app/big.log"

            rail.openFile(t, "/srv/app/big.log", "/srv/app")
            assertFalse(rail.state.value.openFile!!.isEditable)
            rail.beginEditingOpenFile()
            assertFalse(rail.state.value.openFile!!.isEditing)
            rail.requestSaveOpenFile("overwrite\n")
            assertNull(chat.pendingConfirmation.value)

            // A normal file edited, then the gateway disconnects: the write is refused before confirmation.
            fake.textFiles["/srv/app/small.txt"] = "hello\n"
            rail.openFile(t, "/srv/app/small.txt", "/srv/app")
            rail.beginEditingOpenFile()
            fake.dropConnection("g1")
            delay(100)
            rail.requestSaveOpenFile("world\n")
            assertNull(chat.pendingConfirmation.value)
            assertTrue(rail.state.value.openFile!!.saveError!!.contains("disconnected"))
            assertEquals(0, fake.calls("fsWriteText").size)
        }
    }

    @Test
    fun lossyNonUtf8FilesRemainReadOnlyAndRefuseSave() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            // The upstream decodes with `errors="replace"`, turning each invalid byte into a 3-byte
            // U+FFFD so the text's UTF-8 length differs from the raw `byteSize`.
            fake.textFiles["/srv/app/latin1.txt"] = "caf�\n"
            fake.textByteSizes["/srv/app/latin1.txt"] = 5

            rail.openFile(t, "/srv/app/latin1.txt", "/srv/app")
            assertTrue(rail.state.value.openFile!!.hasLossyUtf8)
            assertFalse(rail.state.value.openFile!!.isEditable)
            rail.beginEditingOpenFile()
            assertFalse(rail.state.value.openFile!!.isEditing)
            rail.requestSaveOpenFile("cafe\n")
            assertNull(chat.pendingConfirmation.value)
            assertEquals(0, fake.calls("fsWriteText").size)
        }
    }

    @Test
    fun reviewShipBarCommitContextAndConfirmedShipActions() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            fake.gitRoot = "/srv/app"
            fake.repoStatus = GitRepoStatus(
                branch = "feat/batch9", defaultBranch = "main", detached = false, ahead = 1u, behind = 0u,
                staged = 1u, unstaged = 0u, untracked = 0u, conflicted = 0u, changed = 1u, added = 5u, removed = 1u,
                files = emptyList(),
            )
            fake.reviewFiles = listOf(ReviewFile("src/app.swift", 5u, 1u, "M", true))

            rail.refreshReview(t)
            assertEquals(fake.shipInfo, rail.state.value.reviews[ref]?.shipInfo?.value)

            rail.loadCommitContext(t)
            assertEquals(fake.commitContext, rail.state.value.reviews[ref]?.commitContext?.value)

            // A whitespace-only commit message is rejected client-side, before any confirmation.
            rail.requestGitCommit(t, "   \n ", push = false)
            assertNull(chat.pendingConfirmation.value)
            assertEquals("Commit message cannot be empty.", chat.lastError.value)

            rail.requestGitCommit(t, "feat: add ship bar", push = true)
            val commitConfirm = requireNotNull(chat.pendingConfirmation.value)
            assertEquals(0, fake.committedMessages.size)
            chat.confirm(commitConfirm)
            assertEquals(1, fake.committedMessages.size)
            assertEquals("/srv/app", fake.committedMessages.first().repo)
            assertEquals("feat: add ship bar", fake.committedMessages.first().message)
            assertTrue(fake.committedMessages.first().push)
            assertEquals("", rail.state.value.reviews[ref]?.commitDraft)
            assertEquals("Committed and pushed changes.", chat.lastNotice.value)

            rail.requestGitPush(t)
            chat.confirm(requireNotNull(chat.pendingConfirmation.value))
            assertEquals(listOf("gitPush /srv/app"), fake.calls("gitPush"))

            rail.requestGitCreatePr(t)
            chat.confirm(requireNotNull(chat.pendingConfirmation.value))
            assertEquals(listOf("gitCreatePr /srv/app"), fake.calls("gitCreatePr"))
            assertEquals("Created PR: https://github.com/nous/hermes/pull/42", chat.lastNotice.value)
            assertFalse(rail.state.value.reviews[ref]!!.shipping)
            assertNotNull(rail.state.value.reviews[ref]?.status)
        }
    }
}
