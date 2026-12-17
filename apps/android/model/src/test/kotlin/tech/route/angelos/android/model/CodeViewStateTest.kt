package tech.route.angelos.android.model

import tech.route.angelos.android.core.CodeHighlightEngine
import tech.route.angelos.android.core.CodeLanguage
import tech.route.angelos.android.core.CodeMatch
import tech.route.angelos.android.core.CodeTokenKind
import tech.route.angelos.android.core.DiffGutterKind
import tech.route.angelos.android.core.DiffLineKind
import tech.route.angelos.android.core.GitRepoStatus
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.ReviewFile
import tech.route.angelos.android.core.diffGutterMarks
import tech.route.angelos.android.core.findInCode
import tech.route.angelos.android.core.highlightCode
import tech.route.angelos.android.core.parseUnifiedDiff
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class CodeViewStateTest {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun findStateCyclesCaseMatchesHandlesEmojiAndCap() {
        val text = "Alpha alpha ALPHA\n😀 alpha tail"
        var state = CodeViewState("doc", 1L).openFind().setQuery("alpha")
        assertEquals("", state.matchCountLabel)
        assertTrue(state.findPending)

        val insensitive = findInCode(text, state.query, state.caseSensitive)
        state = state.applyFindResults("doc", 1L, state.findRevision, insensitive)
        assertEquals("1/4", state.matchCountLabel)
        assertEquals(CodeMatch(0u, 0u, 5u), state.activeMatch)
        assertEquals(3, state.matchesByLine[0]?.size)
        // Emoji is 2 UTF-16 units + space = index 3.
        assertEquals(CodeMatch(1u, 3u, 8u), state.matchesByLine[1]?.single()?.match)

        state = state.nextMatch()
        assertEquals("2/4", state.matchCountLabel)
        state = state.previousMatch().previousMatch()
        assertEquals("4/4", state.matchCountLabel)
        assertEquals(1u, state.activeMatch?.line)

        // Toggle case sensitivity -> only lowercase matches remain (2).
        state = state.toggleCaseSensitive()
        assertTrue(state.findPending)
        val sensitive = findInCode(text, state.query, state.caseSensitive)
        state = state.applyFindResults("doc", 1L, state.findRevision, sensitive)
        assertEquals("1/2", state.matchCountLabel)

        // Empty query and newline query produce no matches.
        assertEquals("", state.setQuery("").matchCountLabel)
        val withNewline = state.setQuery("a\nb")
        assertFalse(withNewline.findPending)
        assertEquals("0/0", withNewline.matchCountLabel)

        // Core's 10,000-match cap formats with a "+" suffix.
        val dense = "a".repeat(CODE_MAX_FIND_MATCHES + 50)
        var capped = CodeViewState("dense", 1L).openFind().setQuery("a")
        capped = capped.applyFindResults("dense", 1L, capped.findRevision, findInCode(dense, "a", true))
        assertEquals(CODE_MAX_FIND_MATCHES, capped.matches.size)
        assertEquals("1/10,000+", capped.matchCountLabel)
    }

    @Test
    fun findDropsStaleResultsAcrossQueryRevisionAndDocumentChanges() {
        val s0 = CodeViewState("a.rs", 1L).openFind().setQuery("fn")
        val rev1 = s0.findRevision
        val s1 = s0.setQuery("let")
        // Stale query revision dropped.
        val afterStaleQuery = s1.applyFindResults("a.rs", 1L, rev1, listOf(CodeMatch(0u, 0u, 2u)))
        assertEquals(s1, afterStaleQuery)
        assertTrue(afterStaleQuery.matches.isEmpty())

        // Stale document revision dropped.
        val s2 = s1.forDocument("a.rs", 2L)
        assertTrue(s2.findOpen)
        assertEquals("let", s2.query)
        val afterStaleDocRev = s2.applyFindResults("a.rs", 1L, s2.findRevision, listOf(CodeMatch(0u, 0u, 3u)))
        assertEquals(s2, afterStaleDocRev)

        // Switching to a different document resets wrap/find and drops prior results.
        val wrapped = s2.toggleWrap()
        assertTrue(wrapped.wrap)
        val switched = wrapped.forDocument("b.rs", 3L)
        assertFalse(switched.wrap)
        assertFalse(switched.findOpen)
        assertEquals("", switched.query)
        assertEquals(switched, switched.applyFindResults("a.rs", 2L, s2.findRevision, listOf(CodeMatch(0u, 0u, 3u))))
    }

    @Test
    fun goToLineValidatesOneBasedBoundsAndErrorsInline() {
        assertEquals(GoToLineResult.Valid(0), parseGoToLine("1", 50))
        assertEquals(GoToLineResult.Valid(49), parseGoToLine(" 50 ", 50))
        assertTrue(parseGoToLine("", 50) is GoToLineResult.Invalid)
        assertTrue(parseGoToLine("0", 50) is GoToLineResult.Invalid)
        assertTrue(parseGoToLine("-3", 50) is GoToLineResult.Invalid)
        assertTrue(parseGoToLine("51", 50) is GoToLineResult.Invalid)
        assertTrue(parseGoToLine("99999999999999999", 50) is GoToLineResult.Invalid)
        assertEquals(GoToLineResult.Valid(0), parseGoToLine("1", 0))

        val withMatch = CodeViewState("a.rs", 1L).openFind().setQuery("foo").let {
            it.applyFindResults("a.rs", 1L, it.findRevision, listOf(CodeMatch(0u, 200u, 203u)))
        }
        val opened = withMatch.openGoTo().setGoToInput("0")
        assertNull(opened.activeMatch)
        assertTrue(opened.matches.isEmpty())
        val (errored, targetNull) = opened.submitGoTo(10)
        assertNull(targetNull)
        assertTrue(errored.gotoOpen)
        assertTrue(errored.gotoError!!.contains("1"))

        val (jumped, targetValid) = errored.setGoToInput("7").submitGoTo(10)
        assertEquals(6, targetValid)
        assertFalse(jumped.gotoOpen)
        assertNull(jumped.gotoError)
        assertEquals(6, jumped.highlightedLine)
        assertNull(jumped.toggleWrap().activeMatch)
    }

    @Test
    fun displayCapPreservesSurrogatePairsAndFullTextRemainsSearchable() {
        assertEquals(DisplayLine("hello", 0), capDisplayLine("hello"))
        val longLine = "x".repeat(CODE_DISPLAY_LINE_CAP) + "needle"
        val capped = capDisplayLine(longLine)
        assertEquals(CODE_DISPLAY_LINE_CAP, capped.text.length)
        assertEquals(6, capped.truncatedChars)
        assertEquals("… 6 more chars", capped.tailLabel)
        // Find still searches the full uncapped text.
        val matches = findInCode(longLine, "needle", caseSensitive = true)
        assertEquals(listOf(CodeMatch(0u, CODE_DISPLAY_LINE_CAP.toUInt(), (CODE_DISPLAY_LINE_CAP + 6).toUInt())), matches)

        // Surrogate pair straddling the cap is not split in half.
        val emoji = "\uD83D\uDE00" // 2 UTF-16 code units
        val boundary = "a".repeat(CODE_DISPLAY_LINE_CAP - 1) + emoji + "z"
        val safe = capDisplayLine(boundary)
        assertEquals(CODE_DISPLAY_LINE_CAP - 1, safe.text.length)
        assertEquals(3, safe.truncatedChars)
        assertFalse(Character.isHighSurrogate(safe.text.last()))
    }

    @Test
    fun gutterMappingAndDiffHelpersHandleBoundsStagedPriorityAndCopy() {
        val diff = """
            diff --git a/a.rs b/a.rs
            @@ -1,4 +1,4 @@
            -old
            +mod
             keep
            -del
             tail
            +add
        """.trimIndent()
        val marks = diffGutterMarks(diff)
        val full = gutterMarksByLine(marks, lineCount = 10)
        assertEquals(DiffGutterKind.MODIFIED, full[0])
        assertEquals(DiffGutterKind.DELETED, full[2])
        assertEquals(DiffGutterKind.ADDED, full[3])
        // Marks past the delivered line count (e.g. truncated file) are dropped.
        val truncated = gutterMarksByLine(marks, lineCount = 2)
        assertEquals(setOf(0), truncated.keys)

        // Working-tree (staged=false) wins over staged=true; staged-only falls back; unchanged -> null.
        val both = listOf(ReviewFile("a.rs", 1u, 0u, "M", staged = true), ReviewFile("a.rs", 2u, 1u, "M", staged = false))
        assertEquals(false, gutterDiffStagedChoice(both, "a.rs"))
        assertEquals(true, gutterDiffStagedChoice(listOf(ReviewFile("a.rs", 1u, 0u, "M", staged = true)), "a.rs"))
        assertNull(gutterDiffStagedChoice(both, "other.rs"))

        val parsed = parseUnifiedDiff(diff)
        assertEquals(
            listOf(DiffLineKind.FILE, DiffLineKind.HUNK, DiffLineKind.REMOVED, DiffLineKind.ADDED, DiffLineKind.CONTEXT, DiffLineKind.REMOVED, DiffLineKind.CONTEXT, DiffLineKind.ADDED),
            parsed.map { it.kind },
        )
        assertTrue(diffCopyText(parsed).contains("\n-old\n+mod\n keep\n-del\n tail\n+add"))
        assertEquals(2, gutterDigits(5))
        assertEquals(4, gutterDigits(5_000))
    }

    @Test
    fun controllerDropsStaleHighlightsAndFetchesGutterForFilesOnly() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val rail = model.chat.rail
            val target = rail.railTarget(ref)!!
            fake.textFiles["/srv/app/a.rs"] = "fn first() {}\nlet b = 2;\n"
            fake.reviewFiles = listOf(ReviewFile("a.rs", 1u, 0u, "M", staged = false))
            fake.stagedDiffs["a.rs" to false] = "diff --git a/a.rs b/a.rs\n@@ -1,1 +1,2 @@\n fn first() {}\n+let b = 2;\n"
            rail.refreshFiles(target)

            // Pause first highlight so reload supersedes it before rev1 finishes.
            val gate1 = CompletableDeferred<Unit>()
            var calls = 0
            rail.codeHighlighter = { text, lang ->
                val call = ++calls
                if (call == 1) gate1.await()
                highlightCode(text, lang)
            }
            coroutineScope {
                val openJob = launch { rail.openFile(target, "/srv/app/a.rs") }
                while (calls == 0) yield()
                // Immediate plain fallback is already visible while tree-sitter runs off main.
                val plain = rail.state.value.openFile?.content?.value as FileContent.Text
                assertEquals(CodeHighlightEngine.FALLBACK, plain.code.engine)
                assertEquals(CodeLanguage.RUST, plain.language)

                // Reload with new file contents while rev1 highlight is still in flight.
                fake.textFiles["/srv/app/a.rs"] = "fn second() {}\nlet b = 2;\n"
                rail.reloadOpenFile()
                val afterReload = rail.state.value.openFile!!.content.value as FileContent.Text
                assertEquals("fn second() {}", afterReload.code.lines[0].text)
                assertEquals(CodeHighlightEngine.TREE_SITTER, afterReload.code.engine)
                assertEquals(CodeTokenKind.KEYWORD, afterReload.code.lines[0].spans.first().kind)

                // Release stale rev1 highlight: must NOT overwrite rev2!
                gate1.complete(Unit)
                openJob.join()
            }
            val finalText = rail.state.value.openFile!!.content.value as FileContent.Text
            assertEquals("fn second() {}", finalText.code.lines[0].text)

            // Gutter marks arrive for Files without blocking the file load.
            rail.openFileGutterJob?.join()
            assertEquals(mapOf(1 to DiffGutterKind.ADDED), rail.state.value.openFile?.gutterMarks)

            // Staged-only fallback when working-tree has no entry.
            fake.reviewFiles = listOf(ReviewFile("a.rs", 1u, 0u, "M", staged = true))
            fake.stagedDiffs["a.rs" to true] = "diff --git a/a.rs b/a.rs\n@@ -1,2 +1,2 @@\n-fn old() {}\n+fn second() {}\n let b = 2;\n"
            rail.reloadOpenFile()
            rail.openFileGutterJob?.join()
            assertEquals(mapOf(0 to DiffGutterKind.MODIFIED), rail.state.value.openFile?.gutterMarks)

            // Non-git or error fails silently with no gutter and no error banner.
            fake.fail["fsGitRoot"] = HermesException.Rpc(500L, "git broke")
            rail.reloadOpenFile()
            rail.openFileGutterJob?.join()
            assertTrue(rail.state.value.openFile!!.gutterMarks.isEmpty())
            assertNull(model.chat.lastError.value)
            fake.fail.remove("fsGitRoot")

            // Message/artifact files (root = "/") never fetch diff gutter (D7).
            val gitCallsBefore = fake.calls("fsGitRoot").size
            rail.openFile(target, "/srv/app/a.rs", root = "/")
            rail.openFileGutterJob?.join()
            assertEquals(gitCallsBefore, fake.calls("fsGitRoot").size)
            assertTrue(rail.state.value.openFile!!.gutterMarks.isEmpty())
        }
    }

    @Test
    fun delayedHighlightAfterReloadAndSavePreservesNewEdits() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val rail = model.chat.rail
            val target = rail.railTarget(ref)!!
            fake.textFiles["/srv/app/a.rs"] = "fn v1() {}\n"
            rail.refreshFiles(target)
            rail.openFile(target, "/srv/app/a.rs")
            var started = CompletableDeferred<Unit>()
            var release = CompletableDeferred<Unit>()
            rail.codeHighlighter = { text, lang -> started.complete(Unit); release.await(); highlightCode(text, lang) }
            suspend fun verifyPreservesDraft(draft: String, action: suspend () -> Unit) = coroutineScope {
                started = CompletableDeferred()
                release = CompletableDeferred()
                val job = launch { action() }
                started.await()
                assertFalse(rail.state.value.openFile!!.isEditing)
                rail.beginEditingOpenFile()
                rail.updateOpenFileDraft(draft)
                release.complete(Unit)
                job.join()
                val open = rail.state.value.openFile!!
                assertTrue(open.isEditing)
                assertEquals(draft, open.draftText)
                assertEquals(CodeHighlightEngine.TREE_SITTER, (open.content.value as FileContent.Text).code.engine)
            }
            rail.beginEditingOpenFile()
            fake.textFiles["/srv/app/a.rs"] = "fn v2() {}\n"
            verifyPreservesDraft("fn reload_draft() {}\n") { rail.reloadOpenFile() }
            verifyPreservesDraft("fn save_draft() {}\n") {
                rail.saveEditedFile(target, "/srv/app", "/srv/app/a.rs", "fn v2() {}\n", "fn v3() {}\n")
            }
        }
    }

    @Test
    fun reviewSelectionDistinguishesStagedAndUnstagedAndDropsStaleDiffs() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val rail = model.chat.rail
            val target = rail.railTarget(ref)!!
            fake.repoStatus = GitRepoStatus("main", "main", false, 0u, 0u, 1u, 1u, 0u, 0u, 2u, 2u, 0u, emptyList())
            val unstaged = ReviewFile("same.rs", 1u, 0u, "M", staged = false)
            val staged = ReviewFile("same.rs", 1u, 0u, "M", staged = true)
            fake.reviewFiles = listOf(unstaged, staged)
            fake.stagedDiffs["same.rs" to false] = "@@ -1 +1 @@\n-a\n+unstaged\n"
            fake.stagedDiffs["same.rs" to true] = "@@ -1 +1 @@\n-a\n+staged\n"
            rail.refreshReview(target)

            // Pause the unstaged diff while the user switches to the staged entry for the SAME path.
            val gate = CompletableDeferred<Unit>()
            fake.diffGate = gate
            coroutineScope {
                val slowUnstaged = launch { rail.selectReviewFile(target, unstaged) }
                while (fake.calls("gitReviewDiff").isEmpty()) yield()

                fake.diffGate = null
                rail.selectReviewFile(target, staged)
                assertEquals(staged, rail.state.value.reviews[ref]?.selected)
                assertEquals(listOf("staged"), rail.state.value.reviews[ref]?.diff?.value?.filter { it.kind == DiffLineKind.ADDED }?.map { it.text })

                // Releasing the earlier unstaged diff must NOT overwrite the staged diff!
                gate.complete(Unit)
                slowUnstaged.join()
            }
            assertEquals(staged, rail.state.value.reviews[ref]?.selected)
            assertEquals(listOf("staged"), rail.state.value.reviews[ref]?.diff?.value?.filter { it.kind == DiffLineKind.ADDED }?.map { it.text })

            // Refresh keeps the staged entry mounted (Loaded, never Loading) and swaps in updated lines.
            val refreshGate = CompletableDeferred<Unit>()
            fake.diffGate = refreshGate
            fake.stagedDiffs["same.rs" to true] = "@@ -1 +1 @@\n-a\n+staged_v2\n"
            val diffCallsBefore = fake.calls("gitReviewDiff").size
            coroutineScope {
                val refreshJob = launch { rail.refreshReview(target) }
                while (fake.calls("gitReviewDiff").size == diffCallsBefore) yield()
                assertTrue(rail.state.value.reviews[ref]?.diff is LoadState.Loaded)
                assertEquals(listOf("staged"), rail.state.value.reviews[ref]?.diff?.value?.filter { it.kind == DiffLineKind.ADDED }?.map { it.text })
                refreshGate.complete(Unit)
                refreshJob.join()
            }
            fake.diffGate = null
            assertEquals(staged, rail.state.value.reviews[ref]?.selected)
            assertEquals(listOf("staged_v2"), rail.state.value.reviews[ref]?.diff?.value?.filter { it.kind == DiffLineKind.ADDED }?.map { it.text })

            // Clearing selection returns to the file list cleanly.
            rail.clearReviewSelection(ref)
            assertNull(rail.state.value.reviews[ref]?.selected)
            assertNull(rail.state.value.reviews[ref]?.diff)
        }
    }
}
