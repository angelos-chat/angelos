package tech.route.angelos.android.model

import tech.route.angelos.android.core.Artifact
import tech.route.angelos.android.core.ArtifactKind
import tech.route.angelos.android.core.ArtifactScan
import tech.route.angelos.android.core.ConfirmationKind
import tech.route.angelos.android.core.DiffLineKind
import tech.route.angelos.android.core.FailedDelegationInfo
import tech.route.angelos.android.core.GitRepoStatus
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.ReviewFile
import tech.route.angelos.android.core.RollbackCheckpoint
import tech.route.angelos.android.core.RollbackListing
import tech.route.angelos.android.core.RollbackRestoreOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SubagentRoster
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM ports of the Review / Agents & Processes / Checkpoints / Artifacts / cleanup cases of
 * `WorkspaceRailTests.swift` that Pass 1 left out.
 */
class WorkspaceRailPass2Tests {
    @get:Rule
    val directory = TemporaryFolder()

    private fun status(staged: UInt = 0u, unstaged: UInt = 0u) = GitRepoStatus(
        branch = "main", defaultBranch = "main", detached = false, ahead = 0u, behind = 0u,
        staged = staged, unstaged = unstaged, untracked = 0u, conflicted = 0u,
        changed = staged + unstaged, added = 3u, removed = 1u, files = emptyList(),
    )

    private suspend fun waitUntil(what: String, condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(10)
        }
        throw AssertionError("timed out waiting for $what")
    }

    @Test
    fun reviewListsChangesShowsDiffsAndAsksBeforeEveryWrite() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            rail.refreshReview(t)
            assertEquals("not a repository: an empty state, not an error", false, rail.state.value.reviews[ref]?.isRepo)
            assertEquals(0, rail.state.value.reviews[ref]?.files?.value?.size)

            fake.repoStatus = status(staged = 1u, unstaged = 1u)
            fake.reviewFiles = listOf(
                ReviewFile("a.rs", 2u, 1u, "M", false),
                ReviewFile("b.rs", 1u, 0u, "A", true),
            )
            fake.diffs["a.rs"] = "diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-old\n+new\n"
            rail.refreshReview(t)
            assertEquals(listOf("a.rs", "b.rs"), rail.state.value.reviews[ref]?.files?.value?.map { it.path })
            assertEquals("gitReviewList /srv/app uncommitted", fake.calls("gitReviewList").last())
            assertEquals("fsGitRoot /srv/app", fake.calls("fsGitRoot").last())

            rail.selectReviewFile(t, fake.reviewFiles[0])
            assertEquals(
                listOf(DiffLineKind.FILE, DiffLineKind.HUNK, DiffLineKind.REMOVED, DiffLineKind.ADDED),
                rail.state.value.reviews[ref]?.diff?.value?.map { it.kind },
            )
            rail.selectReviewFile(t, fake.reviewFiles[1])
            assertEquals(
                listOf("gitReviewDiff a.rs staged=false", "gitReviewDiff b.rs staged=true"),
                fake.calls("gitReviewDiff"),
            )

            rail.requestGitWrite(t, GitWrite.Revert, "a.rs")
            val revert = requireNotNull(chat.pendingConfirmation.value)
            assertEquals(ConfirmationKind.GitRevert("/srv/app", "a.rs"), revert.kind)
            assertTrue(revert.isDestructive)
            assertFalse(revert.returnConfirms)
            assertTrue("nothing is written before the confirmation", fake.calls("gitRevert").isEmpty())
            chat.confirm(revert)
            assertEquals(listOf("gitRevert /srv/app a.rs"), fake.calls("gitRevert"))
            assertEquals("Discarded “a.rs”.", chat.lastNotice.value)

            rail.requestGitWrite(t, GitWrite.Stage, null)
            val stage = requireNotNull(chat.pendingConfirmation.value)
            assertFalse(stage.isDestructive)
            assertEquals("Stage all changes?", stage.heading)
            chat.confirm(stage)
            assertEquals(listOf("gitStage /srv/app *"), fake.calls("gitStage"))

            fake.fail["gitUnstage"] = HermesException.Rpc(400L, "git operation failed")
            rail.requestGitWrite(t, GitWrite.Unstage, "b.rs")
            chat.confirm(requireNotNull(chat.pendingConfirmation.value))
            assertEquals("Gateway error 400: git operation failed", chat.lastError.value)

            rail.setReviewScope(t, ReviewScope.Branch)
            assertEquals("gitReviewList /srv/app branch", fake.calls("gitReviewList").last())
            assertNull(rail.state.value.reviews[ref]?.selected)
            chat.dismissConfirmation()
            rail.requestGitWrite(t, GitWrite.Revert, "a.rs")
            assertNull("the branch scope is read-only", chat.pendingConfirmation.value)
        }
    }

    @Test
    fun aFileChangingToolRefreshesAnOpenReview() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val rail = model.chat.rail
            rail.refreshReview(rail.railTarget(ref)!!)
            val before = fake.calls("fsGitRoot").size
            rail.onSessionEvent(ref, SessionEvent.ToolComplete("t1", "write_file", "", null, "+x", null, null))
            waitUntil("review refreshed") { fake.calls("fsGitRoot").size == before + 1 }
        }
    }

    @Test
    fun processesAreKilledAndStoppedOnlyAfterConfirmation() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            fake.processes["s1"] = listOf(fakeProcess("p1"), fakeProcess("p2"), fakeProcess("p3", running = false))
            rail.showRail(RailPane.Activity).join()
            assertEquals(3, rail.state.value.activity[ref]?.processes?.value?.size)

            rail.requestKill(t, fake.processes["s1"]!![0])
            val kill = requireNotNull(chat.pendingConfirmation.value)
            assertEquals("Kill “npm run p1”?", kill.heading)
            assertTrue(kill.isDestructive)
            assertTrue(fake.calls("processKill").isEmpty())
            chat.confirm(kill)
            assertEquals(listOf("processKill s1 p1"), fake.calls("processKill"))
            assertEquals(
                "the list is read again",
                listOf("p2", "p3"),
                rail.state.value.activity[ref]?.processes?.value?.map { it.processId },
            )

            rail.requestStopAll(t)
            val stop = requireNotNull(chat.pendingConfirmation.value)
            assertEquals("Stop the running process?", stop.heading)
            chat.confirm(stop)
            assertEquals("Stopped 1 process and interrupted 1 background delegation.", chat.lastNotice.value)

            fake.fail["processList"] = HermesException.Refused("not_found", "gone")
            rail.refreshProcesses(t)
            assertEquals("The gateway no longer has this session.", rail.state.value.activity[ref]?.processes?.error)
        }
    }

    @Test
    fun subagentEventsBuildTheStackAndTheRosterReconcilesWithoutResurrectingFinishedChildren() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            fun send(type: String, id: String, status: String? = null, tool: String? = null, preview: String? = null) =
                rail.onSessionEvent(ref, SessionEvent.Subagent(type, subagentUpdate(id, status = status, tool = tool, preview = preview)))
            send("subagent.start", "a", status = "running")
            send("subagent.tool", "a", tool = "read_file", preview = "src/a.rs")
            send("subagent.start", "b", status = "running")
            send("subagent.complete", "b", status = "timeout")
            var rows = rail.state.value.activity[ref]!!.subagents
            assertEquals("a timeout is a failure", listOf("running", "failed"), rows.map { it.status })
            assertEquals(listOf("Read File(“src/a.rs”)"), rows[0].stream)
            assertEquals("read_file", rows[0].currentTool)
            assertEquals("Timed out after ?s", rows[1].summary)

            // The roster still lists b (its record is not cleaned up yet) and a new child c.
            fake.rosters["s1"] = SubagentRoster(
                listOf(fakeSubagent("a"), fakeSubagent("b"), fakeSubagent("c", accepting = false)),
                listOf(FailedDelegationInfo("d9", 2u, "failed", "lost", "boom", null, null)),
            )
            rail.refreshSubagents(t)
            rows = rail.state.value.activity[ref]!!.subagents
            assertEquals(listOf("a", "b", "c", "delegation:d9:2"), rows.map { it.id })
            assertEquals(
                "a finished child is never revived by a roster",
                listOf("running", "failed", "running", "failed"),
                rows.map { it.status },
            )
            assertEquals("a cold row is seeded with its last tool", listOf("Read File"), rows[2].stream)

            send("subagent.start", "b", status = "running")
            assertEquals("nor by a late event", "failed", rail.state.value.activity[ref]!!.subagents[1].status)

            fake.tails["a"] = "child transcript"
            rail.loadSubagentTail(t, "a")
            assertEquals("child transcript", rail.state.value.activity[ref]?.tails?.get("a")?.value?.text)
            assertTrue(rail.steerSubagent(t, "a", "focus"))
            fake.steerStatus = "rejected"
            assertFalse(rail.steerSubagent(t, "c", "focus"))
            assertEquals("The subagent no longer takes steers.", chat.lastNotice.value)

            rail.requestInterrupt(t, rows[0])
            val stop = requireNotNull(chat.pendingConfirmation.value)
            assertEquals("Stop the subagent “goal a”?", stop.heading)
            assertTrue(fake.calls("subagentInterrupt").isEmpty())
            chat.confirm(stop)
            assertEquals(listOf("subagentInterrupt a"), fake.calls("subagentInterrupt"))
            assertEquals("interrupted", rail.state.value.activity[ref]!!.subagents[0].status)
        }
    }

    @Test
    fun aRestoreAsksFirstAndAWholeTreeRestoreReloadsTheTranscript() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            val checkpoint = RollbackCheckpoint("abcdef1234", "2026-11-10T10:00", "before edit")
            fake.checkpoints["s1"] = RollbackListing(true, listOf(checkpoint))
            rail.refreshCheckpoints(t)
            assertEquals(listOf("abcdef1234"), rail.state.value.rollback[ref]?.listing?.value?.checkpoints?.map { it.hash })
            rail.selectCheckpoint(t, "abcdef1234")
            assertEquals(
                listOf("new"),
                rail.state.value.rollback[ref]?.diff?.value?.filter { it.kind == DiffLineKind.ADDED }?.map { it.text },
            )
            assertEquals(" a.txt | 2 +-", rail.state.value.rollback[ref]?.stat)

            rail.requestRestore(t, checkpoint, file = "a.txt")
            val fileRestore = requireNotNull(chat.pendingConfirmation.value)
            assertEquals("Restore “a.txt” from “before edit”?", fileRestore.heading)
            assertTrue(fake.calls("rollbackRestore").isEmpty())
            val resumes = fake.calls("resumeSession").size
            chat.confirm(fileRestore)
            assertEquals(listOf("rollbackRestore s1 abcdef1234 file=a.txt all=false"), fake.calls("rollbackRestore"))
            assertEquals("a file restore leaves the conversation alone", resumes, fake.calls("resumeSession").size)

            rail.requestRestore(t, checkpoint, all = true)
            val whole = requireNotNull(chat.pendingConfirmation.value)
            assertTrue(whole.message.contains("your own edits included"))
            chat.confirm(whole)
            assertEquals("rollbackRestore s1 abcdef1234 file=- all=true", fake.calls("rollbackRestore").last())
            assertEquals("the rewound turn leaves the screen", resumes + 1, fake.calls("resumeSession").size)
            assertTrue(chat.lastNotice.value!!.contains("newest turn was removed"))

            // A whole-tree restore refused as busy may still have restored files: say so, show the real state.
            fake.fail["rollbackRestore"] = HermesException.Refused("session_busy", "busy")
            val resumesBeforeBusy = fake.calls("resumeSession").size
            rail.refreshReview(t)
            val reviewsBeforeBusy = fake.calls("fsGitRoot").size
            rail.requestRestore(t, checkpoint)
            chat.confirm(requireNotNull(chat.pendingConfirmation.value))
            assertTrue(
                chat.lastError.value.orEmpty(),
                chat.lastError.value!!.contains("Files may have been restored; the conversation was not rewound"),
            )
            assertEquals("the transcript is read again", resumesBeforeBusy + 1, fake.calls("resumeSession").size)
            assertEquals("the open Review is read again", reviewsBeforeBusy + 1, fake.calls("fsGitRoot").size)
            // A file restore refused as busy is the plain refusal (only disk is touched).
            rail.requestRestore(t, checkpoint, file = "a.txt")
            chat.confirm(requireNotNull(chat.pendingConfirmation.value))
            assertEquals("The session is busy with a turn. Try again when it finishes.", chat.lastError.value)

            fake.fail.remove("rollbackRestore")
            fake.restoreOutcome = RollbackRestoreOutcome(
                false, null, null, "Checkpoint not found", null,
                emptyList(), emptyList(), emptyList(), emptyList(), null,
            )
            rail.requestRestore(t, checkpoint)
            chat.confirm(requireNotNull(chat.pendingConfirmation.value))
            assertEquals("The checkpoint was not restored: Checkpoint not found.", chat.lastError.value)
        }
    }

    @Test
    fun artifactsOpenInTheViewerOrThePreviewAndInsertAsReferences() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            val session = chat.selected.value!!
            val image = Artifact(ArtifactKind.IMAGE, "/tmp/out/chart.png", "chart.png", 2.0)
            val link = Artifact(ArtifactKind.LINK, "https://example.com/report", "report", 1.0)
            fake.artifactScans["s1"] = ArtifactScan(listOf(image, link), 10u, true)
            fake.fail["sessionArtifacts"] = HermesException.Connection("down")
            rail.refreshArtifacts(t)
            assertEquals("Connection failed: down", rail.state.value.artifacts[ref]?.error)
            fake.fail.remove("sessionArtifacts")
            rail.refreshArtifacts(t)
            assertEquals(listOf("chart.png", "report"), rail.state.value.artifacts[ref]?.value?.artifacts?.map { it.label })

            fake.images["/tmp/out/chart.png"] = byteArrayOf(1)
            rail.openArtifact(t, image)
            assertEquals(
                "a path the gateway named is read with the root `/`",
                "fsReadImage g1 / /tmp/out/chart.png",
                fake.calls("fsReadImage").last(),
            )
            rail.openArtifact(t, link)
            assertNull("a link artifact asks first", rail.state.value.previews[ref]?.selected)
            assertEquals("example.com", chat.trustedLinks.pending.value?.site)
            chat.trustedLinks.openPending()
            assertEquals("https://example.com/report", rail.state.value.previews[ref]?.selected?.source)
            assertEquals(RailPane.Preview, rail.railPane)

            rail.insertArtifact(t, image)
            assertEquals("@file:/tmp/out/chart.png ", session.draft.value)
            rail.insertArtifact(t, link)
            assertEquals("@file:/tmp/out/chart.png https://example.com/report ", session.draft.value)

            assertEquals("/tmp/a b.png", WorkspaceRailController.artifactPath(Artifact(ArtifactKind.IMAGE, "file:///tmp/a%20b.png", "a b.png", 0.0)))
            assertNull(WorkspaceRailController.artifactPath(Artifact(ArtifactKind.IMAGE, "data:image/png;base64,AA", "x", 0.0)))
            val bad = Artifact(ArtifactKind.FILE, "relative/x.txt", "x.txt", 0.0)
            rail.openArtifact(t, bad)
            assertTrue(chat.lastError.value!!.contains("not an absolute path"))
        }
    }

    @Test
    fun closingTheSessionForgetsEveryPass2PaneAndRemovingAGatewayClearsThem() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val rail = model.chat.rail
            val t = rail.railTarget(ref)!!
            fake.repoStatus = status(unstaged = 1u)
            rail.refreshReview(t)
            rail.refreshArtifacts(t)
            rail.refreshCheckpoints(t)
            rail.refreshActivity(t)
            rail.refreshGlobalAgentRoster("g1")
            assertNotNull(rail.state.value.reviews[ref])
            assertNotNull(rail.state.value.artifacts[ref])
            assertNotNull(rail.state.value.rollback[ref])
            assertNotNull(rail.state.value.activity[ref])

            model.chat.closeSession(ref)
            assertNull(rail.state.value.reviews[ref])
            assertNull(rail.state.value.artifacts[ref])
            assertNull(rail.state.value.rollback[ref])
            assertNull(rail.state.value.activity[ref])

            rail.forgetGateway("g1")
            assertTrue(rail.state.value.globalAgents.isEmpty())
        }
    }

    @Test
    fun reviewUsesTheRepositoryRootWhenTheProjectFolderIsASubfolder() {
        railWithModel(directory) { _, fake, model ->
            fake.projectPrimary = "/srv/app/pkg"
            fake.projectFolders = listOf("/srv/app/pkg")
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/app/pkg")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            fake.gitRoot = "/srv/app"
            fake.repoStatus = status(unstaged = 1u)
            fake.reviewFiles = listOf(ReviewFile("src/index.ts", 1u, 1u, "M", false))
            rail.refreshReview(t)
            assertEquals(listOf("fsGitRoot /srv/app/pkg"), fake.calls("fsGitRoot"))
            assertEquals(listOf("gitStatus g1 /srv/app"), fake.calls("gitStatus"))
            assertEquals(listOf("gitReviewList /srv/app uncommitted"), fake.calls("gitReviewList"))
            assertEquals("/srv/app", rail.state.value.reviews[ref]?.repo)
            rail.requestGitWrite(t, GitWrite.Revert, null)
            val revert = requireNotNull(chat.pendingConfirmation.value)
            assertEquals(ConfirmationKind.GitRevert("/srv/app", null), revert.kind)
            assertTrue("the confirmation names the folder the revert acts on", revert.message.contains("/srv/app"))
            chat.confirm(revert)
            assertEquals(listOf("gitRevert /srv/app *"), fake.calls("gitRevert"))

            fake.gitRoot = null
            fake.repoStatus = null
            rail.refreshReview(t)
            assertEquals("no repository root: not a repository", false, rail.state.value.reviews[ref]?.isRepo)
            assertNull(rail.state.value.reviews[ref]?.repo)
        }
    }

    @Test
    fun lateAnswersAfterACloseRecreateNothingAndPendingRefreshesAreCancelled() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val chat = model.chat
            val rail = chat.rail
            val t = rail.railTarget(ref)!!
            fake.tails["a"] = "late"
            fake.tailDelay = 150
            coroutineScope {
                val tail = launch { rail.loadSubagentTail(t, "a") }
                waitUntil("tail asked") { fake.calls("subagentTail").isNotEmpty() }
                rail.refreshReview(t)
                rail.scheduleRailRefresh(ref, RailPane.Review, delayMs = 30_000)
                assertNotNull(rail.refreshTasks[RailRefreshKey(ref, RailPane.Review)])
                chat.closeSession(ref)
                assertTrue("the closed session's refreshes are cancelled", rail.refreshTasks.isEmpty())
                tail.join()
                assertNull("the late tail did not recreate the pane", rail.state.value.activity[ref])
                rail.refreshProcesses(t)
                rail.refreshSubagents(t)
                rail.refreshFiles(t)
                rail.refreshReview(t)
                rail.refreshArtifacts(t)
                rail.refreshCheckpoints(t)
                assertNull(rail.state.value.activity[ref])
                assertNull(rail.state.value.files[ref])
                assertNull(rail.state.value.reviews[ref])
                assertNull(rail.state.value.artifacts[ref])
                assertNull(rail.state.value.rollback[ref])

                // Reopened meanwhile: an answer meant for the closed pane does not land in the new one.
                railOpenSession(model, fake, "s1")
                fake.tails["a"] = "stale"
                val stale = launch { rail.loadSubagentTail(t, "a") }
                waitUntil("asked again") { fake.calls("subagentTail").size == 2 }
                chat.closeSession(ref)
                railOpenSession(model, fake, "s1")
                stale.join()
                assertNull(
                    "the answer belonged to the closed pane",
                    rail.state.value.activity[ref]?.tails?.get("a")?.value,
                )
            }
        }
    }

    @Test
    fun reloadingADirectPageBumpsItsReloadToken() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val rail = model.chat.rail
            rail.openPreview(ref, "https://example.com/", reveal = false)
            val tab = rail.state.value.previews[ref]!!.selected!!
            assertEquals(0, tab.reloadToken)
            rail.reloadPreview(ref, tab.id)
            rail.reloadPreview(ref, tab.id)
            assertEquals(2, rail.state.value.previews[ref]!!.selected!!.reloadToken)
        }
    }
}
