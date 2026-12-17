package tech.route.angelos.android.model

import tech.route.angelos.android.core.AttachmentResult
import tech.route.angelos.android.core.ApprovalPrompt
import tech.route.angelos.android.core.BotSession
import tech.route.angelos.android.core.BranchOutcome
import tech.route.angelos.android.core.CompressOutcome
import tech.route.angelos.android.core.ConfirmationKind
import tech.route.angelos.android.core.ContextBreakdown
import tech.route.angelos.android.core.ContextCategory
import tech.route.angelos.android.core.ContextFile
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.CronDelivery
import tech.route.angelos.android.core.CronJob
import tech.route.angelos.android.core.CronSessionRow
import tech.route.angelos.android.core.DiscoveredRepo
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MessagingGroupKind
import tech.route.angelos.android.core.MessagingTopic
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProjectNode
import tech.route.angelos.android.core.ProjectSessionsPage
import tech.route.angelos.android.core.ProjectSessionsRead
import tech.route.angelos.android.core.ProjectTree
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.RawShareItem
import tech.route.angelos.android.core.RepoDiscovery
import tech.route.angelos.android.core.RewindOutcome
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.SessionEditOutcome
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionExport
import tech.route.angelos.android.core.SessionSearchHit
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.core.TodoListProgress
import tech.route.angelos.android.core.ChatMessageAction
import tech.route.angelos.android.core.todoProgress
import tech.route.angelos.android.core.TopicName
import tech.route.angelos.android.core.TranscriptMessage
import tech.route.angelos.android.core.UsageBar
import tech.route.angelos.android.core.UsageBars
import tech.route.angelos.android.core.archivedDeletionQuestion
import tech.route.angelos.android.core.confirmationText
import tech.route.angelos.android.core.conversationSessions
import tech.route.angelos.android.core.cronJobGroups
import tech.route.angelos.android.core.cronSessionRows
import tech.route.angelos.android.core.deleteProjectConfirmation
import tech.route.angelos.android.core.groupSessionsByProject
import tech.route.angelos.android.core.listedSessions
import tech.route.angelos.android.core.liveSyncCronJobsIntervalSecs
import tech.route.angelos.android.core.liveSyncCronRunsIntervalSecs
import tech.route.angelos.android.core.liveSyncFlagWriteGuardMs
import tech.route.angelos.android.core.messagingRowDetail
import tech.route.angelos.android.core.messagingSections
import tech.route.angelos.android.core.prepareSharePayload
import tech.route.angelos.android.core.splitCronJobTitle
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ChatControllerTest {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun delayedMultiProfileRowsSettleWithoutOptionalReads() {
        withSingleThreadModel { _, gateway, model ->
            val sidebar = CompletableDeferred<Unit>()
            val projects = CompletableDeferred<Unit>()
            gateway.sidebarGate = sidebar
            gateway.projectGate = projects
            try {
                eventually { gateway.calls("sidebar g1").size == 1 }
                sidebar.complete(Unit)
                val rows = model.chat.recent.first { it["g1"]?.rows?.size == 2 }.getValue("g1")
                assertFalse("Initial rows still wait on optional enrichment", rows.loading)
                assertEquals(emptyList<String>(), gateway.calls("listProjects"))
                assertEquals(emptyList<String>(), gateway.calls("projectTree"))
                assertEquals(emptyList<String>(), gateway.calls("discoverRepos"))
            } finally {
                sidebar.complete(Unit)
                projects.complete(Unit)
            }
        }
    }

    @Test
    fun aModelPickedOnAnotherClientReachesAnOpenChatThroughTheList() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            fun listModel(name: String) {
                gateway.sidebarRows = gateway.sidebarRows.map { group ->
                    group.copy(sessions = group.sessions.map { it.copy(model = name) })
                }
            }
            listModel("base-model")
            val initial = model.chat.recent.first { it["g1"]?.rows?.size == 2 }.getValue("g1")
            model.chat.refresh("g1").join()
            model.chat.open("g1", initial.rows.first()).join()
            val session = requireNotNull(model.chat.selected.value)
            model.chat.refresh("g1").join()
            eventually { session.marks.value.info.model == "base-model" }

            // The Mac switches the chat's model: the gateway's list says so, and the open chat follows.
            listModel("big")
            gateway.emitGateway("g1", "sessions.changed", "{}")
            eventually { session.marks.value.info.model == "big" }

            // A pick made here is not undone by a list that has not caught up with it yet.
            session.state.updateInfo { it.copy(model = "picked-here") }
            session.publish()
            model.chat.refresh("g1").join()
            assertEquals("picked-here", session.marks.value.info.model)
        }
    }

    @Test
    fun backAndBurstedSessionEventsDoNotReloadOptionalSections() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            val initial = model.chat.recent.first { it["g1"]?.rows?.size == 2 }.getValue("g1")
            model.chat.refresh("g1").join()
            val before = gateway.calls("sidebar").size
            val projects = gateway.calls("projectTree").size
            val cron = gateway.calls("cronJobs").size
            model.chat.open("g1", initial.rows.first()).join()
            model.chat.showRecent().join()
            assertEquals(before, gateway.calls("sidebar").size)

            gateway.sidebarRows = gateway.sidebarRows.map { group ->
                group.copy(sessions = group.sessions.map { it.copy(title = "Updated fixture") })
            }
            val gate = CompletableDeferred<Unit>()
            gateway.sidebarGate = gate
            try {
                repeat(10) { gateway.emitGateway("g1", "sessions.changed", "{}") }
                eventually { gateway.calls("sidebar").size == before + 1 }
                gate.complete(Unit)
                model.chat.recent.first { it["g1"]?.rows?.firstOrNull()?.title == "Updated fixture" }
            } finally {
                gate.complete(Unit)
            }
            assertEquals(before + 1, gateway.calls("sidebar").size)
            assertEquals(projects, gateway.calls("projectTree").size)
            assertEquals(cron, gateway.calls("cronJobs").size)
        }
    }

    @Test
    fun sidebarGroupingRunsOffTheModelThreadOncePerBurstAndKeepsUnchangedRows() {
        val trace = RecordingTrace()
        withSingleThreadModel(sidebarTrace = trace) { _, gateway, model ->
            val modelThread = Thread.currentThread()
            model.chat.recent.first { it["g1"]?.rows?.size == 2 }
            model.chat.refresh("g1").join()
            val settled = model.chat.recent.value.getValue("g1")
            val projections = trace.projections.get()

            // An unchanged read neither regroups nor replaces the published rows.
            model.chat.refresh("g1").join()
            assertEquals(projections, trace.projections.get())
            assertSame(settled.rows, model.chat.recent.value.getValue("g1").rows)
            assertSame(settled.profiles, model.chat.recent.value.getValue("g1").profiles)

            // A burst of change events reads and regroups once; the untouched row keeps its object.
            val kept = settled.rows.single { it.sessionId == "stored" }
            gateway.sidebarRows = gateway.sidebarRows.map { group ->
                group.copy(sessions = group.sessions.map { if (it.sessionId == "open") it.copy(title = "Renamed") else it })
            }
            val reads = trace.requests.get()
            repeat(10) { gateway.emitGateway("g1", "sessions.changed", "{}") }
            model.chat.recent.first { it["g1"]?.rows?.any { row -> row.title == "Renamed" } == true }
            delay(450)
            assertEquals(reads + 1, trace.requests.get())
            assertEquals(projections + 1, trace.projections.get())
            assertSame(kept, model.chat.recent.value.getValue("g1").rows.single { it.sessionId == "stored" })
            assertTrue(trace.threads.isNotEmpty())
            assertTrue("Grouping ran on the model thread", trace.threads.none { it === modelThread })
            assertEquals("No optional section was read", 0, trace.sections.get())
        }
    }

    @Test
    fun aSlowGroupingOfAnOlderReadNeverPublishesOverANewerPin() {
        val trace = RecordingTrace()
        withSingleThreadModel(sidebarTrace = trace) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 2 }
            model.chat.refresh("g1").join()
            gateway.sidebarRows = gateway.sidebarRows.map { group ->
                group.copy(sessions = group.sessions.map { it.copy(title = "Renamed elsewhere") })
            }
            val release = CountDownLatch(1)
            trace.hold = release
            val started = trace.projections.get()
            val refresh = model.chat.refresh("g1")
            try {
                eventually { trace.projections.get() == started + 1 }
                model.chat.setPinned("g1", "open", "default", true).join()
                model.chat.recent.first { it["g1"]?.rows?.firstOrNull { row -> row.sessionId == "open" }?.pinned == true }
            } finally {
                release.countDown()
            }
            refresh.join()
            delay(50)
            val open = model.chat.recent.value.getValue("g1").rows.single { it.sessionId == "open" }
            assertTrue("The older grouping overwrote the pin", open.pinned)
            assertEquals("Renamed elsewhere", open.title)
            assertEquals(started + 2, trace.projections.get())
            assertEquals(listOf("setSessionPinned open true"), gateway.calls("setSessionPinned"))
            assertFalse(model.chat.recent.value.getValue("g1").loading)
        }
    }

    @Test
    fun aFailedSectionReadIsRetriedAndASidebarFailureClearsOnRetry() {
        withSingleThreadModel { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 2 }
            val work = ProfileScope("g1", "work")
            gateway.fail["listProjects"] = HermesException.Timeout("project.list")
            model.chat.loadSidebarSection(work, ChatController.SidebarSection.Projects).join()
            assertNotNull(model.chat.storedProjects.value[work]?.error)
            gateway.fail.remove("listProjects")
            // The failed read did not mark the section loaded, so asking again reads again.
            model.chat.loadSidebarSection(work, ChatController.SidebarSection.Projects).join()
            assertNotNull(model.chat.storedProjects.value[work]?.value)
            assertEquals(1, gateway.calls("listProjects g1 work").size)
            // A loaded section is not read again until it is invalidated or refreshed by hand.
            model.chat.loadSidebarSection(work, ChatController.SidebarSection.Projects).join()
            assertEquals(1, gateway.calls("listProjects g1 work").size)

            gateway.fail["sidebar"] = HermesException.Timeout("session.list")
            model.chat.refresh("g1").join()
            val failed = model.chat.recent.value.getValue("g1")
            assertNotNull(failed.error)
            assertFalse(failed.loading)
            assertEquals("Cached rows stay on screen", 2, failed.rows.size)
            gateway.fail.remove("sidebar")
            model.chat.refresh("g1").join()
            assertNull(model.chat.recent.value.getValue("g1").error)
            // Each manual refresh also re-read the loaded Projects section, and nothing else.
            eventually { gateway.calls("listProjects g1 work").size == 3 }
            assertEquals(emptyList<String>(), gateway.calls("listProjects g1 default"))
        }
    }

    @Test
    fun repoReviewReadsStoredProjectsBeforeSuggestingRepos() {
        val held = DiscoveredRepo("/srv/api", "API", 2u, 10uL)
        val fresh = DiscoveredRepo("/srv/web", "Web", 1u, 20uL)
        withSingleThreadModel(
            storedProjects = listOf(ProjectInfo("p1", "API", "/srv/api", false, listOf("/srv/api"))),
            discoveredRepos = listOf(held, fresh),
        ) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 2 }
            val work = ProfileScope("g1", "work")
            model.chat.launchRequestRepoReview(work, rescan = true).join()
            val order = gateway.callLog.filter { it.startsWith("listProjects g1 work") || it.startsWith("discoverRepos work") }
            assertEquals(listOf("listProjects g1 work", "discoverRepos work true"), order)
            assertEquals(listOf("/srv/web"), model.chat.repoSuggestions.value[work]?.map { it.root })
        }
    }

    @Test
    fun sidebarPublishesEveryProfileBeforeEnrichmentAndSearchIncludesSecondaryProfiles() {
        withSingleThreadModel { _, gateway, model ->
            val visible = model.chat.recent.first { it["g1"]?.rows?.size == 2 }.getValue("g1")
            assertEquals(listOf("work", "default"), visible.profiles.map { it.profile.name })
            assertEquals(listOf("open", "stored"), visible.rows.map { it.sessionId })
            gateway.searchHits["g1/default"] = listOf(hit("older"))
            gateway.searchHits["g1/work"] = listOf(hit("work-hit", profile = "work"))
            model.chat.search("fixture")
            eventually { model.chat.searchResults.value["g1"]?.value?.size == 2 }
            assertEquals(emptyList<String>(), gateway.calls("discoverRepos"))

            val work = ProfileScope("g1", "work")
            val gate = CompletableDeferred<Unit>()
            gateway.projectGate = gate
            try {
                val discovery = model.chat.discoverSidebarRepos(work)
                eventually { gateway.calls("listProjects g1 work").size == 1 }
                val duplicate = model.chat.loadSidebarSection(work, ChatController.SidebarSection.Projects)
                assertFalse(model.chat.recent.value.getValue("g1").loading)
                assertEquals(emptyList<String>(), gateway.calls("discoverRepos"))
                gate.complete(Unit)
                discovery.join()
                duplicate.join()
            } finally {
                gate.complete(Unit)
            }
            assertEquals(listOf("listProjects g1 work"), gateway.calls("listProjects"))
            assertEquals(listOf("discoverRepos work true"), gateway.calls("discoverRepos"))
        }
    }

    @Test
    fun overlappingSidebarRefreshesShareTheReadAndKeepCachedRows() {
        withSingleThreadModel { _, gateway, model ->
            val initial = model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }.getValue("g1")
            model.chat.refresh("g1").join()
            val before = gateway.calls("sidebar g1").size
            val gate = CompletableDeferred<Unit>()
            gateway.sidebarGate = gate
            try {
                val first = model.chat.refresh("g1")
                eventually { gateway.calls("sidebar g1").size == before + 1 }
                val second = model.chat.refresh("g1")
                yield()
                assertEquals(initial.rows, model.chat.recent.value["g1"]?.rows)
                assertTrue(model.chat.recent.value.getValue("g1").loading)
                gate.complete(Unit)
                first.join()
                second.join()
                assertEquals(1, gateway.calls("sidebar g1").size - before)
                assertEquals(initial.rows, model.chat.recent.value["g1"]?.rows)
            } finally {
                gate.complete(Unit)
            }
        }
    }

    @Test
    fun overlappingSessionSlicesAndRepeatedRefreshesDoNotDuplicateRows() {
        val row = summary("own")
        val message = summary("dm", source = "telegram")
        val group = ProfileSessions(
            profile("default"), sessions = listOf(row, row), error = null,
            messaging = listOf(row, message, message),
        )
        withSingleThreadModel(initialSidebar = listOf(group)) { _, _, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            repeat(2) { model.chat.refresh("g1").join() }
            val section = model.chat.recent.value.getValue("g1").profiles.single()
            assertEquals(listOf("own"), section.sessions.map { it.sessionId })
            assertEquals(listOf("dm"), section.messaging.flatMap { it.rows }.map { it.session.sessionId })
        }
    }

    @Test
    fun delayedSidebarCannotInstallAfterSwitchingAndRemovingItsGateway() {
        withSingleThreadModel { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.refresh("g1").join()
            gateway.sidebarRows = listOf(ProfileSessions(profile("default"), listOf(summary("other")), null))
            model.addGateway(remoteGateway("g2", "ws://127.0.0.1:2/api/ws"))
            model.chat.recent.first { it["g2"]?.rows?.isNotEmpty() == true }
            model.chat.refresh("g2").join()

            val before = gateway.calls("sidebar g1").size
            val gate = CompletableDeferred<Unit>()
            gateway.sidebarGate = gate
            gateway.sidebarRows = listOf(ProfileSessions(profile("default"), listOf(summary("stale")), null))
            val refresh = model.chat.refresh("g1")
            try {
                eventually { gateway.calls("sidebar g1").size == before + 1 }
                model.selectGateway("g2")
                eventually { model.activeGateway.value?.id == "g2" }
                model.removeGateway("g1")
            } finally {
                gate.complete(Unit)
            }
            refresh.join()
            assertFalse(model.chat.recent.value.containsKey("g1"))
            assertEquals(listOf("other"), model.chat.recent.value["g2"]?.rows?.map { it.sessionId })
        }
    }

    @Test
    fun coldSearchUsesProfileDiscoveryWhileTheSidebarSnapshotIsPending() {
        withSingleThreadModel { _, gateway, model ->
            val gate = CompletableDeferred<Unit>()
            gateway.sidebarGate = gate
            try {
                eventually { gateway.calls("sidebar g1").isNotEmpty() }
                gateway.searchHits["g1/default"] = listOf(hit("older"))
                gateway.searchHits["g1/work"] = listOf(hit("work-hit", profile = "work"))
                model.chat.search("fixture")
                eventually { model.chat.searchResults.value["g1"]?.value?.size == 2 }
                assertTrue(model.chat.recent.value.getValue("g1").rows.isEmpty())
                assertEquals(
                    setOf("searchSessions g1 work fixture", "searchSessions g1 default fixture"),
                    gateway.calls("searchSessions g1").toSet(),
                )
            } finally {
                gate.complete(Unit)
            }
        }
    }

    @Test
    fun recentSessionsResumeAndSendThroughTheModelsGatewayCallbacks() {
        withSingleThreadModel { _, gateway, model ->
            val listed = model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }.getValue("g1")
            assertEquals(listOf("open", "stored"), listed.rows.map { it.sessionId })
            model.chat.open("g1", listed.rows.last()).join()
            val opened = requireNotNull(model.chat.selected.value)
            assertEquals(listOf("History"), opened.transcript.value.entries.filterIsInstance<ChatMessage>().map { it.text })
            assertEquals(StreamingMessage("Still here", "Thinking"), opened.streaming.value)
            assertEquals("Stored chat", opened.marks.value.title)

            model.chat.showRecent().join()
            assertNull(model.chat.selected.value)
            gateway.emit(opened.ref, SessionEvent.MessageComplete("Still here", "complete", null, null, null, null, null))
            opened.marks.first { it.unread }
            model.chat.open("g1", listed.rows.last()).join()
            assertFalse(opened.marks.value.unread)

            model.chat.showRecent().join()
            model.chat.newSession("g1").join()
            val created = requireNotNull(model.chat.selected.value)
            assertTrue(created.isLocalDraft)
            assertTrue(gateway.calls("createSession").isEmpty())
            model.chat.editDraft(created, "  Hello Hermes  ").join()
            model.chat.send(created).join()
            assertEquals(SessionRef("g1", "new"), created.ref)
            assertEquals(listOf(created.ref to "Hello Hermes"), gateway.submitted)
            assertEquals("", created.draft.value)
            assertTrue(created.transcript.value.sending)

            gateway.emit(created.ref, SessionEvent.MessageStart("turn"))
            gateway.emit(created.ref, SessionEvent.Reasoning("thinking", "Because"))
            gateway.emit(created.ref, SessionEvent.MessageDelta("Hel"))
            assertEquals(StreamingMessage("Hel", "Because"), created.streaming.first { it.text == "Hel" })
            gateway.emit(created.ref, SessionEvent.MessageDelta("lo"))
            gateway.emit(created.ref, SessionEvent.ApprovalRequested(
                ApprovalPrompt("approve", 1, "echo hello", "Needs approval", listOf("once", "deny"), false),
            ))
            gateway.emit(created.ref, SessionEvent.PromptSettled("approve"))
            gateway.emit(created.ref, SessionEvent.MessageDelta(" again"))
            gateway.emit(created.ref, SessionEvent.MessageComplete("Hello again", "complete", null, null, null, null, null))
            val completed = created.transcript.first {
                (it.entries.lastOrNull() as? ChatMessage)?.text == " again"
            }
            assertEquals(listOf("Hello Hermes", "Hello", " again"), completed.entries.filterIsInstance<ChatMessage>().map { it.text })
            assertEquals("settled", completed.entries.filterIsInstance<ApprovalRequest>().single().resolution)
            assertFalse(created.marks.value.isRunning)
            assertFalse(created.transcript.value.sending)
            assertEquals(StreamingMessage(), opened.streaming.value)
        }
    }

    // MARK: - Batch 3: Messaging, topics & cron

    @Test
    fun cronRunsAreSeparateFromConversationsAcrossProfiles() {
        val groups = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(
                    summary("chat", source = null, updated = 500u),
                    summary("cron-old", source = "cron", updated = 100u),
                    summary("terminal", source = "cli", updated = 400u),
                ),
                error = null,
            ),
            ProfileSessions(
                profile = profile("work", isDefault = false),
                sessions = listOf(
                    summary("cron-new", source = " CRON\n", updated = 300u, profile = "work"),
                    summary("named-cron", source = "desktop", updated = 200u, profile = "work"),
                ),
                error = null,
            ),
        )
        val conversationIds = groups.flatMap(::conversationSessions).map { it.sessionId }
        assertEquals(listOf("chat", "terminal", "named-cron"), conversationIds)
        val cron = cronSessionRows(groups)
        assertEquals(listOf("cron-new", "cron-old"), cron.map { it.session.sessionId })
        assertEquals(listOf("work", "default"), cron.map { it.profile })
        assertTrue(cronSessionRows(emptyList()).isEmpty())
        assertTrue(cron.map { it.session.sessionId }.intersect(conversationIds.toSet()).isEmpty())
    }

    @Test
    fun messagingConversationsGroupByPlatformWithDesktopsLabelsNewestFirst() {
        val groups = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = emptyList(),
                error = null,
                messaging = listOf(
                    summary("tg1", source = "telegram", updated = 100u),
                    summary("dc1", source = "discord", updated = 300u),
                    summary("tg2", source = " Telegram", updated = 200u),
                    summary("odd", source = "gui", updated = 999u),
                ),
            ),
            ProfileSessions(
                profile = profile("work", isDefault = false),
                sessions = emptyList(),
                error = null,
                messaging = listOf(
                    summary("wa1", source = "whatsapp", updated = 50u, profile = "work"),
                    summary("im1", source = "bluebubbles", updated = 10u, profile = "work"),
                ),
            ),
        )
        val sections = messagingSections(groups, emptyMap(), emptyMap())
        assertEquals(listOf("Discord", "Telegram", "WhatsApp", "iMessage"), sections.map { it.label })
        assertEquals(listOf("tg2", "tg1"), sections[1].rows.map { it.session.sessionId })
        assertEquals("work", sections[2].rows.first().profile)
    }

    @Test
    fun cronRunsGroupByJobNewestJobFirst() {
        fun run(id: String, title: String, at: ULong) = CronSessionRow(
            profile = "default",
            session = summary(id, source = "cron", updated = at, title = title).copy(startedAt = at),
        )
        val rows = listOf(
            run("c", "Price watch · Nov 11 20:10", 30u),
            run("b", "Backup · Nov 11 20:05", 20u),
            run("a", "Price watch · Nov 11 20:00", 10u),
            run("d", "cron j9", 5u),
        )
        val groups = cronJobGroups(rows)
        assertEquals(listOf("Price watch", "Backup", "cron j9"), groups.map { it.name })
        assertEquals(listOf("c", "a"), groups[0].runs.map { it.session.sessionId })
        assertEquals("Nov 11 20:10", splitCronJobTitle("Price watch · Nov 11 20:10").`when`)
        assertEquals("A · B", splitCronJobTitle("A · B · Nov 11 20:10").job)
        assertNull(splitCronJobTitle("Plain · title").`when`)
    }

    @Test
    fun telegramConversationsSplitBotDMsGroupsAndTopicsShowingFullSessionHistory() {
        val dmSession1 = summary("tg-dm-1", source = "telegram", updated = 100u, title = "DM Old").copy(
            startedAt = 90u, messageCount = 5u, preview = "old dm",
            chatId = "111", chatType = "dm", chatName = "Alice",
        )
        val dmSession2 = summary("tg-dm-2", source = "telegram", updated = 200u, title = "DM New").copy(
            startedAt = 190u, messageCount = 3u, preview = "new dm",
            chatId = "111", chatType = "dm", chatName = "Alice",
        )
        val groupSession1 = summary("tg-grp-1", source = "telegram", updated = 150u, title = "Group Session 1").copy(
            startedAt = 140u, messageCount = 10u, preview = "grp 1",
            chatId = "-1001", chatType = "group", chatName = "Hermes Dev",
        )
        val groupSession2 = summary("tg-grp-2", source = "telegram", updated = 250u, title = "Group Session 2").copy(
            startedAt = 240u, messageCount = 8u, preview = "grp 2",
            chatId = "-1001", chatType = "group", chatName = "Hermes Dev",
        )
        val topicGeneral1 = summary("tg-forum-gen-1", source = "telegram", updated = 120u, title = "General 1").copy(
            startedAt = 110u, messageCount = 4u, preview = "gen 1",
            chatId = "-1002", chatType = "supergroup", chatName = "Hermes Community", threadId = "1", threadName = "General",
        )
        val topicSupport1 = summary("tg-forum-sup-1", source = "telegram", updated = 130u, title = "Support Old").copy(
            startedAt = 125u, messageCount = 6u, preview = "sup 1",
            chatId = "-1002", chatType = "supergroup", chatName = "Hermes Community", threadId = "42", threadName = "Support",
        )
        val topicSupport2 = summary("tg-forum-sup-2", source = "telegram", updated = 300u, title = "Support New").copy(
            startedAt = 290u, messageCount = 2u, preview = "sup 2",
            chatId = "-1002", chatType = "supergroup", chatName = "Hermes Community", threadId = "42", threadName = "Support",
        )
        val groups = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = emptyList(),
                error = null,
                messaging = listOf(dmSession1, dmSession2, groupSession1, groupSession2, topicGeneral1, topicSupport1, topicSupport2),
            ),
        )
        val sections = messagingSections(groups, emptyMap(), emptyMap())
        assertEquals(1, sections.size)
        val telegram = sections[0]
        assertEquals("telegram", telegram.source)
        assertEquals("Telegram", telegram.label)
        assertEquals(7, telegram.rows.size)
        assertEquals(3, telegram.conversations.size)

        val forumGroup = telegram.conversations[0]
        assertEquals("Hermes Community", forumGroup.title)
        assertEquals(MessagingGroupKind.FORUM_GROUP, forumGroup.kind)
        assertEquals(listOf("tg-forum-sup-2", "tg-forum-sup-1", "tg-forum-gen-1"), forumGroup.rows.map { it.session.sessionId })
        assertEquals(2, forumGroup.topics.size)
        assertEquals("Support", forumGroup.topics[0].title)
        assertEquals("42", forumGroup.topics[0].id)
        assertEquals(listOf("tg-forum-sup-2", "tg-forum-sup-1"), forumGroup.topics[0].rows.map { it.session.sessionId })
        assertEquals("General", forumGroup.topics[1].title)
        assertEquals("1", forumGroup.topics[1].id)
        assertEquals(listOf("tg-forum-gen-1"), forumGroup.topics[1].rows.map { it.session.sessionId })

        val devGroup = telegram.conversations[1]
        assertEquals("Hermes Dev", devGroup.title)
        assertEquals(MessagingGroupKind.GROUP, devGroup.kind)
        assertEquals(listOf("tg-grp-2", "tg-grp-1"), devGroup.rows.map { it.session.sessionId })
        assertTrue(devGroup.topics.isEmpty())

        val dm = telegram.conversations[2]
        assertEquals("Alice", dm.title)
        assertEquals(MessagingGroupKind.DIRECT, dm.kind)
        assertEquals(listOf("tg-dm-2", "tg-dm-1"), dm.rows.map { it.session.sessionId })
        assertTrue(dm.topics.isEmpty())
    }

    @Test
    fun aMessagingConversationIsListedByPlatformAndOpensWithItsHistory() {
        val telegram = summary("tg1", source = "telegram", updated = 2000u, title = null).copy(
            messageCount = 4u, preview = "sent from my phone", model = "claude-fable-5-2",
        )
        val initialRows = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(summary("app", source = "gui", updated = 1500u)),
                error = null,
                messaging = listOf(telegram),
            ),
        )
        withSingleThreadModel(initialSidebar = initialRows, initialResumeText = "hello from Telegram", streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.messaging?.isNotEmpty() == true }
            val sections = model.chat.messagingSections("g1")
            assertEquals(listOf("Telegram"), sections.map { it.label })
            assertEquals(listOf("app"), model.chat.recent.value["g1"]?.profiles?.first()?.sessions?.map { it.sessionId })

            model.chat.open("g1", telegram).join()
            assertEquals(listOf("resumeSession g1 tg1"), gateway.calls("resumeSession"))
            val ref = SessionRef("g1", "tg1")
            val opened = requireNotNull(model.chat.sessions.value[ref])
            assertEquals(listOf("hello from Telegram"), opened.transcript.value.entries.filterIsInstance<ChatMessage>().map { it.text })
            assertEquals("claude-fable-5-2", opened.state.info.model)
            assertEquals("Telegram", model.chat.messagingPlatform(ref))
            assertNull(model.chat.messagingPlatform(SessionRef("g1", "app")))
        }
    }

    @Test
    fun anOpenMessagingConversationReloadsWhenItsChatMovesOnButNotMidTurn() {
        fun listing(updated: ULong, count: UInt): List<ProfileSessions> {
            val telegram = summary("tg1", source = "telegram", updated = updated, title = null).copy(messageCount = count)
            return listOf(
                ProfileSessions(
                    profile = profile("default"),
                    sessions = listOf(summary("app", source = "gui", updated = 1500u)),
                    error = null,
                    messaging = listOf(telegram),
                ),
            )
        }
        withSingleThreadModel(initialSidebar = listing(2000u, 4u), initialResumeText = "initial", streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.messaging?.isNotEmpty() == true }
            val tgSummary = model.chat.messagingSections("g1").first().rows.first().session
            val appSummary = model.chat.recent.value.getValue("g1").rows.first()
            val ref = SessionRef("g1", "tg1")

            model.chat.open("g1", tgSummary).join()
            model.chat.open("g1", appSummary).join()
            model.chat.refresh("g1").join()
            assertEquals(1, gateway.calls("resumeSession g1 tg1").size)

            gateway.sidebarRows = listing(2100u, 6u)
            gateway.resumeText = "a reply sent in Telegram"
            model.chat.refresh("g1").join()
            val tgSession = requireNotNull(model.chat.sessions.value[ref])
            tgSession.transcript.first {
                it.entries.filterIsInstance<ChatMessage>().map { m -> m.text } == listOf("a reply sent in Telegram")
            }
            assertTrue(tgSession.marks.first { it.unread }.unread)
            assertEquals(2, gateway.calls("resumeSession g1 tg1").size)

            // Mid-turn: a refresh does not replace the streaming turn; it reloads after the turn completes.
            gateway.emit(ref, SessionEvent.MessageStart(null))
            gateway.sidebarRows = listing(2200u, 8u)
            model.chat.refresh("g1").join()
            assertEquals(2, gateway.calls("resumeSession g1 tg1").size)
            gateway.emit(ref, SessionEvent.MessageComplete("done", "complete", null, null, null, null, null))
            eventually { gateway.calls("resumeSession g1 tg1").size == 3 }
        }
    }

    @Test
    fun aTopicIsCalledByTheNameHermesKeepsOncePerConnection() {
        val row = summary("tg1", source = "telegram", updated = 2000u, title = "Docker alternatives").copy(
            chatId = "-1003", chatType = "group", chatName = "Forum", threadId = "779",
        )
        val initialRows = listOf(
            ProfileSessions(profile = profile("default"), sessions = emptyList(), error = null, messaging = listOf(row)),
        )
        withSingleThreadModel(
            initialSidebar = initialRows,
            storedTopicNames = listOf(TopicName(chatId = "-1003", threadId = "779", name = "Sandboxing")),
        ) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.profiles?.isNotEmpty() == true }
            model.connections.first { it["g1"] == ConnectionState.Connected }
            model.chat.loadSidebarSection(ProfileScope("g1", "default"), ChatController.SidebarSection.Messaging).join()
            model.chat.recent.first {
                it["g1"]?.messaging?.firstOrNull()?.conversations?.firstOrNull()?.topics?.firstOrNull()?.title == "Sandboxing"
            }
            val topic = model.chat.messagingSections("g1").first().conversations.first().topics.first()
            assertEquals("Sandboxing", topic.title)
            assertTrue(topic.named)
            model.chat.refresh("g1").join()
            assertEquals(1, gateway.calls("topicNames").size)
        }
    }

    private fun forumTopicListing(): List<ProfileSessions> {
        val row = summary("tg1", source = "telegram", updated = 2000u, title = "Docker alternatives").copy(
            chatId = "-1003", chatType = "group", chatName = "Forum", threadId = "779",
        )
        return listOf(ProfileSessions(profile = profile("default"), sessions = emptyList(), error = null, messaging = listOf(row)))
    }

    private suspend fun firstTopic(model: AppModel): MessagingTopic {
        model.chat.recent.first { it["g1"]?.profiles?.isNotEmpty() == true }
        model.connections.first { it["g1"] == ConnectionState.Connected }
        model.chat.loadSidebarSection(ProfileScope("g1", "default"), ChatController.SidebarSection.Messaging).join()
        model.chat.recent.first { it["g1"]?.messaging?.firstOrNull()?.conversations?.firstOrNull()?.topics?.isNotEmpty() == true }
        return model.chat.messagingSections("g1").first().conversations.first().topics.first()
    }

    @Test
    fun renamingATopicSavesItInHermesAndItsHeaderTakesTheNewName() {
        withSingleThreadModel(initialSidebar = forumTopicListing(), streamOnResume = false) { _, gateway, model ->
            val standIn = firstTopic(model)
            assertFalse(standIn.named)
            val target = requireNotNull(standIn.renameTarget("g1", "telegram"))
            assertEquals(TopicTarget("g1", "default", "-1003", "779", ""), target)

            model.chat.requestRenameTopic(target)
            val request = requireNotNull(model.chat.renameRequest.value)
            assertEquals(RenameRequest.Topic(target), request)
            assertEquals("Rename Topic", request.heading)
            assertEquals("", request.current)

            assertTrue(model.chat.commitRename(request, " Sandboxing "))
            assertNull(model.chat.renameRequest.value)
            assertEquals(listOf("setTopicName g1 default -1003 779 [ Sandboxing ]"), gateway.calls("setTopicName"))
            assertEquals("Saved “Sandboxing” in Hermes.", model.chat.lastNotice.value)
            model.chat.recent.first {
                it["g1"]?.messaging?.firstOrNull()?.conversations?.firstOrNull()?.topics?.firstOrNull()?.title == "Sandboxing"
            }
            val renamed = model.chat.messagingSections("g1").first().conversations.first().topics.first()
            assertTrue(renamed.named)
            // Named now, the dialog opens on that name.
            assertEquals("Sandboxing", RenameRequest.Topic(requireNotNull(renamed.renameTarget("g1", "telegram"))).current)
        }
    }

    @Test
    fun anEmptyNameClearsTheTopicNameAndSaysSo() {
        withSingleThreadModel(
            initialSidebar = forumTopicListing(),
            streamOnResume = false,
            storedTopicNames = listOf(TopicName(chatId = "-1003", threadId = "779", name = "Sandboxing")),
        ) { _, gateway, model ->
            val named = firstTopic(model)
            assertEquals("Sandboxing", named.title)
            val request = RenameRequest.Topic(requireNotNull(named.renameTarget("g1", "telegram")))
            assertEquals("Sandboxing", request.current)

            assertTrue(model.chat.commitRename(request, "   "))
            assertEquals("Cleared the topic’s name in Hermes.", model.chat.lastNotice.value)
            assertEquals(1, gateway.calls("setTopicName").size)
            model.chat.recent.first {
                it["g1"]?.messaging?.firstOrNull()?.conversations?.firstOrNull()?.topics?.firstOrNull()?.named == false
            }
        }
    }

    @Test
    fun aTopicRenameThatFailsKeepsTheDialogOpenAndShowsTheError() {
        withSingleThreadModel(initialSidebar = forumTopicListing(), streamOnResume = false) { _, gateway, model ->
            val topic = firstTopic(model)
            val target = requireNotNull(topic.renameTarget("g1", "telegram"))
            model.chat.requestRenameTopic(target)
            val request = requireNotNull(model.chat.renameRequest.value)
            gateway.fail["setTopicName"] = HermesException.Unavailable("bad gateway")

            assertFalse(model.chat.commitRename(request, "Sandboxing"))
            assertEquals(request, model.chat.renameRequest.value)
            assertTrue(model.chat.lastError.value.orEmpty().contains("bad gateway"))
            assertNull(model.chat.lastNotice.value)
            assertEquals(topic.title, model.chat.messagingSections("g1").first().conversations.first().topics.first().title)

            gateway.fail.remove("setTopicName")
            assertTrue(model.chat.commitRename(request, "Sandboxing"))
            assertNull(model.chat.renameRequest.value)
        }
    }

    @Test
    fun aCronRunIsListedInTheTopicItsJobPostsTo() {
        val topicRow = summary("tg1", source = "telegram", updated = 1000u, title = "Prices").copy(
            startedAt = 900u, chatId = "-1003", chatType = "group", chatName = "Forum", threadId = "1678",
        )
        val run = summary("local-abc", source = "cron", updated = 2000u, title = "Price watch · Nov 11 20:05").copy(
            startedAt = 1990u,
        )
        val other = summary("local-def", source = "cron", updated = 2100u, title = "Something else · Nov 11 20:06").copy(
            startedAt = 2090u,
        )
        val initialRows = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(run, other),
                error = null,
                messaging = listOf(topicRow),
            ),
        )
        val jobs = listOf(
            cronJob(
                id = "a1",
                name = "Price watch",
                deliveries = listOf(
                    CronDelivery("a1", "Price watch", "Price watch", "telegram", "-1003", "1678"),
                ),
            ),
        )
        withSingleThreadModel(initialSidebar = initialRows, storedCronJobs = jobs) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.profiles?.isNotEmpty() == true }
            model.connections.first { it["g1"] == ConnectionState.Connected }
            assertEquals(emptyList<String>(), gateway.calls("cronJobs"))
            // Opening Messaging alone reads the job deliveries that place a cron run in its topic.
            model.chat.loadSidebarSection(ProfileScope("g1", "default"), ChatController.SidebarSection.Messaging).join()
            model.chat.recent.first {
                it["g1"]?.messaging?.firstOrNull()?.conversations?.firstOrNull()?.topics?.firstOrNull()?.rows?.size == 2
            }
            val conv = model.chat.messagingSections("g1").first().conversations.first()
            assertEquals("Forum", conv.title)
            val topic = conv.topics.first()
            assertEquals(listOf("local-abc", "tg1"), topic.rows.map { it.session.sessionId })
            assertEquals("Cron", messagingRowDetail(topic.rows.first(), showsProfile = false))
            assertEquals(
                listOf("local-def", "local-abc"),
                cronSessionRows(model.chat.recent.value.getValue("g1").rawGroups).map { it.session.sessionId },
            )
            model.chat.refresh("g1").join()
            assertEquals(1, gateway.calls("cronJobs").size)

            // The deliveries stay current while Messaging is loaded, even with Scheduled closed.
            repeat(3) { gateway.emitGateway("g1", "cron.changed", "{}") }
            eventually { gateway.calls("cronJobs").size == 2 }
            delay(450)
            assertEquals(2, gateway.calls("cronJobs").size)
            assertEquals(listOf("local-abc", "tg1"),
                model.chat.messagingSections("g1").first().conversations.first().topics.first().rows.map { it.session.sessionId })
        }
    }

    // MARK: - Batch 4: LiveSync change events, pins & unread marks

    @Test
    fun changeEventsRefreshCronAndMessagingAndPickDesktopsBackstops() {
        val singleProfile = listOf(ProfileSessions(profile("default"), sessions = emptyList(), error = null))
        withSingleThreadModel(initialSidebar = singleProfile, storedCronJobs = listOf(cronJob("a", "a"))) { _, gateway, model ->
            model.connections.first { it["g1"] == ConnectionState.Connected }
            model.chat.showScheduledSection(ProfileScope("g1", "default"), true).join()
            model.chat.recent.first { it["g1"]?.cronJobs?.size == 1 }
            gateway.storedCronJobs = listOf(cronJob("a", "a"), cronJob("b", "b"))
            val readsBefore = gateway.calls("cronJobs").size

            repeat(3) { gateway.emitGateway("g1", "cron.changed", "{}") }
            model.chat.recent.first { it["g1"]?.cronJobs?.size == 2 }
            assertEquals(1, model.chat.cronChangeTick.value["g1"])
            assertEquals(readsBefore + 1, gateway.calls("cronJobs").size)

            val callsBefore = gateway.callLog.size
            gateway.emitGateway("g1", "platforms.changed", "{}")
            gateway.emitGateway("g1", "pairing.changed", "{}")
            delay(450)
            assertEquals(callsBefore, gateway.callLog.size)

            assertNull(model.chat.changeEvents.value["g1"])
            gateway.emitGateway("g1", "gateway.ready", """{"change_events": true, "heartbeat": true}""")
            assertEquals(true, model.chat.changeEvents.first { it["g1"] == true }["g1"])
            assertEquals(300uL, liveSyncCronJobsIntervalSecs(true))
            assertEquals(60uL, liveSyncCronRunsIntervalSecs(true))
            assertEquals(30uL, liveSyncCronJobsIntervalSecs(false))
            assertEquals(8uL, liveSyncCronRunsIntervalSecs(false))

            gateway.emitGateway("g1", "gateway.ready", "{}")
            assertEquals(false, model.chat.changeEvents.first { it["g1"] == false }["g1"])
        }
    }

    @Test
    fun pinnedRowsLeaveTheirGroupsAndPinAndUnreadWritesRollBack() {
        val telegramPinned = summary("tg1", source = "telegram", updated = 3000u, pinned = true)
        val initialRows = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(
                    summary("a", updated = 1500u, pinned = true),
                    summary("b", unread = true),
                    summary("c"),
                ),
                error = null,
                messaging = listOf(telegramPinned, summary("tg2", source = "telegram")),
            ),
        )
        withSingleThreadModel(initialSidebar = initialRows, streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.pinned?.isNotEmpty() == true }
            assertEquals(listOf("tg1", "a"), model.chat.pinnedRows("g1").map { it.id })
            assertEquals(listOf(true, false), model.chat.pinnedRows("g1").map { it.isMessaging })
            assertEquals(
                listOf("b", "c"),
                listedSessions(model.chat.recent.value.getValue("g1").rawGroups.first()).map { it.sessionId },
            )
            assertEquals(
                listOf("tg2"),
                model.chat.messagingSections("g1").flatMap { s -> s.rows.map { it.session.sessionId } },
            )
            val b = SessionRef("g1", "b")
            val c = SessionRef("g1", "c")
            assertTrue(model.chat.isMarkedUnread(b))

            model.chat.setPinned("g1", "c", "default", true).join()
            assertEquals(listOf("setSessionPinned c true"), gateway.calls("setSessionPinned"))
            assertTrue(model.chat.isPinned(c))

            gateway.fail["setSessionPinned"] = HermesException.Refused("revision_conflict", "The session changed on the gateway.")
            model.chat.setPinned("g1", "c", "default", false).join()
            assertTrue(model.chat.isPinned(c))
            assertNotNull(model.chat.recent.value.getValue("g1").error)
            gateway.fail.remove("setSessionPinned")

            model.chat.setUnreadMark("g1", "c", "default", true).join()
            assertTrue(model.chat.isMarkedUnread(c))

            // Mark as Read on a session with only this app's local dot clears the dot and sends nothing to the gateway.
            model.chat.open("g1", summary("x")).join()
            model.chat.open("g1", summary("y")).join()
            val x = SessionRef("g1", "x")
            gateway.emit(x, SessionEvent.MessageComplete("done", null, null, null, null, null, null))
            eventually { model.chat.isMarkedUnread(x) }
            model.chat.setUnreadMark("g1", "x", "default", false).join()
            assertFalse(model.chat.isMarkedUnread(x))
            assertEquals(listOf("setSessionUnread c true"), gateway.calls("setSessionUnread"))

            // Opening a row with the gateway's mark clears it on the gateway.
            model.chat.open("g1", summary("b", unread = true)).join()
            eventually { gateway.calls("setSessionUnread b false").size == 1 }
            assertFalse(model.chat.isMarkedUnread(b))
        }
    }

    @Test
    fun aPinOrUnreadWriteOutranksAnOlderReadUntilConfirmed() {
        val initialRows = listOf(
            ProfileSessions(profile = profile("default"), sessions = listOf(summary("c")), error = null),
        )
        withSingleThreadModel(initialSidebar = initialRows) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            val c = SessionRef("g1", "c")
            model.chat.setPinned("g1", "c", "default", true).join()
            model.chat.refresh("g1").join()
            assertTrue(model.chat.isPinned(c))

            gateway.sidebarRows = listOf(
                ProfileSessions(
                    profile = profile("default"),
                    sessions = listOf(summary("c", pinned = true)),
                    error = null,
                ),
            )
            model.chat.refresh("g1").join()
            assertNull(model.chat.flagWrites[c])

            val startMs = System.currentTimeMillis()
            model.chat.setUnreadMark("g1", "c", "default", true, nowMs = startMs).join()
            assertNotNull(model.chat.flagWrites[c]?.unread)
            model.chat.reapplyFlagWrites("g1", nowMs = startMs + liveSyncFlagWriteGuardMs().toLong() + 1_000L)
            assertNull(model.chat.flagWrites[c])
            model.chat.refresh("g1").join()
            assertFalse(model.chat.isMarkedUnread(c))
        }
    }

    @Test
    fun selectingASessionClearsItsGatewayUnreadMark() {
        val initialRows = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(summary("a"), summary("b")),
                error = null,
            ),
        )
        withSingleThreadModel(initialSidebar = initialRows, streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 2 }
            val a = SessionRef("g1", "a")
            model.chat.open("g1", summary("a")).join()
            model.chat.open("g1", summary("b")).join()
            model.chat.setUnreadMark("g1", "a", "default", true).join()
            assertTrue(model.chat.isMarkedUnread(a))
            model.chat.open("g1", summary("a")).join()
            eventually { gateway.calls("setSessionUnread a false").size == 1 }
            assertFalse(model.chat.isMarkedUnread(a))
        }
    }

    // MARK: - WorkspaceModels: ProjectGroup & confirmation wording

    @Test
    fun sessionsGroupByProjectInTheTreesOrder() {
        val rows = listOf("a", "b", "c", "d").map { summary(it) }
        val tree = ProjectTree(
            projects = listOf(
                projectNode("p1", "API", "/srv/api", listOf("c", "a")),
                projectNode("p2", "Empty", "/srv/e", emptyList()),
                projectNode("home", "Home", null, listOf("d"), noProject = true),
            ),
            activeId = "p1",
        )
        val groups = groupSessionsByProject(rows, tree)
        assertEquals(listOf("API", "Empty", "No Project"), groups.map { it.title })
        assertEquals(listOf("a", "c"), groups[0].sessions.map { it.sessionId })
        assertEquals(listOf("b", "d"), groups[2].sessions.map { it.sessionId })
    }

    @Test
    fun returnConfirmsOnlyNonDestructiveActionsAndProjectConfirmationWordingIsExact() {
        val target = SessionTarget(SessionRef("g1", "s1"), "default", "S1")
        val scope = ProfileScope("g1", "default")
        assertFalse(PendingConfirmation(PendingConfirmation.Action.DeleteSession(target)).returnConfirms)
        assertFalse(PendingConfirmation(PendingConfirmation.Action.Undo(target)).returnConfirms)
        assertFalse(PendingConfirmation(PendingConfirmation.Action.DeleteProject(scope, "p", "P")).returnConfirms)
        assertTrue(PendingConfirmation(PendingConfirmation.Action.Compress(target)).returnConfirms)

        assertFalse(confirmationText(ConfirmationKind.DeleteSession("S1")).returnConfirms)
        assertFalse(confirmationText(ConfirmationKind.Undo).returnConfirms)
        val deleteProject = deleteProjectConfirmation("API v2")
        assertFalse(deleteProject.returnConfirms)
        assertTrue(deleteProject.isDestructive)
        assertEquals("Delete the project “API v2”?", deleteProject.heading)
        assertEquals(
            "The project is removed from this profile. Its sessions and folders stay; the sessions are no longer grouped under it.",
            deleteProject.message,
        )
        assertEquals("Delete", deleteProject.confirmLabel)
        assertTrue(confirmationText(ConfirmationKind.Compress("S1")).returnConfirms)
        assertEquals(
            "Permanently delete “Older”? This cannot be undone.",
            archivedDeletionQuestion("Older"),
        )
    }

    @Test
    fun aProjectsChangedEventRefreshesTheTree() {
        withSingleThreadModel(
            storedProjects = listOf(ProjectInfo("p1", "API", "/srv/api", false, listOf("/srv/api"))),
        ) { _, gateway, model ->
            model.connections.first { it["g1"] == ConnectionState.Connected }
            model.chat.loadSidebarSection(ProfileScope("g1", "work"), ChatController.SidebarSection.Projects).join()
            model.chat.recent.first { it["g1"]?.profiles?.firstOrNull()?.projects?.isNotEmpty() == true }
            val before = gateway.calls("projectTree").size
            gateway.emitGateway("g1", "projects.changed", "{}")
            eventually { gateway.calls("projectTree").size > before }
        }
    }

    /**
     * A project's chats come from the project (`projectSessions`), not only the recents list: its
     * newest chat, which neither of the gateway's lists offers (open nowhere, never ended), shows
     * under it once the project is on screen, and opens like any row. A chat both list takes the
     * list's live state, "Load older" reads the next page, a change read of the lists reads the
     * shown project again, and a project the gateway cannot page keeps the recents grouping.
     */
    @Test
    fun aShownProjectListsTheChatsTheRecentsListLeavesOut() {
        val scope = ProfileScope("g1", "default")
        val recents = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(
                    summary("listed", updated = 300u, title = "Listed").copy(running = true),
                    summary("site-chat", updated = 250u),
                ),
                error = null,
            ),
        )
        val stored = listOf(
            ProjectInfo("p1", "Backend", "/srv/backend", false, listOf("/srv/backend")),
            ProjectInfo("p2", "Site", "/srv/site", false, listOf("/srv/site")),
        )
        withSingleThreadModel(initialSidebar = recents, storedProjects = stored, streamOnResume = false) { _, gateway, model ->
            gateway.projectTrees["g1/default"] = ProjectTree(
                listOf(
                    projectNode("p1", "Backend", "/srv/backend", listOf("retired", "listed", "older")),
                    projectNode("p2", "Site", "/srv/site", listOf("site-chat")),
                ),
                activeId = null,
            )
            gateway.projectChats["g1/default/p1"] = listOf(
                summary("retired", updated = 500u, title = "Price per mail"),
                summary("listed", updated = 100u, title = "Old title"),
                summary("older", updated = 50u, title = "Older chat"),
            )
            fun entry(id: String): ProjectSidebarEntry? {
                val recent = model.chat.recent.value["g1"] ?: return null
                val view = chatListView(listOf(ChatListSource("g1", recent, true, null)), emptyMap(), ChatListTab.Projects)
                return view.gateways["g1"]?.projects?.firstOrNull()?.entries?.firstOrNull { it.project.id == id }
            }
            fun ids(id: String) = entry(id)?.sessions?.map { it.sessionId }

            model.connections.first { it["g1"] == ConnectionState.Connected }
            model.chat.refresh("g1").join()
            model.chat.loadSidebarSection(scope, ChatController.SidebarSection.Projects).join()
            eventually { ids("p1") == listOf("listed") }

            model.chat.showProjects(setOf(scope to "p1")).join()
            eventually { ids("p1") == listOf("retired", "listed") }
            val shown = requireNotNull(entry("p1"))
            assertEquals(listOf("Price per mail", "Listed"), shown.sessions?.map { it.title })
            assertTrue("the recents list's live state", shown.sessions!![1].running)
            assertEquals(true to 3, shown.hasMore to shown.sessionCount)

            model.chat.loadOlderProjectSessions(scope, "p1").join()
            eventually { ids("p1") == listOf("retired", "listed", "older") }
            assertFalse(requireNotNull(entry("p1")).hasMore)
            assertEquals(listOf("projectSessions p1 - -", "projectSessions p1 2 -"), gateway.calls("projectSessions"))

            gateway.emitGateway("g1", "sessions.changed", "{}")
            eventually { gateway.calls("projectSessions").size == 3 }
            assertEquals("projectSessions p1 - 25", gateway.calls("projectSessions").last())
            eventually { ids("p1") == listOf("retired", "listed", "older") }

            model.chat.showProjects(setOf(scope to "p1", scope to "p2")).join()
            eventually { gateway.calls("projectSessions").size == 4 }
            assertEquals("projectSessions p2 - -", gateway.calls("projectSessions").last())
            assertEquals(listOf("site-chat"), ids("p2"))

            model.chat.open("g1", requireNotNull(entry("p1")).sessions!!.first()).join()
            eventually { "resumeSession g1 retired" in gateway.calls("resumeSession") }
            assertEquals(SessionRef("g1", "retired"), model.chat.selected.value?.ref)
        }
    }

    /**
     * The core's list rules, wired: "Load older" during a read sends nothing; a refresh during
     * "Load older" goes out at once and the older page, answering after it, is dropped; a project off
     * screen when the lists move is not read until it shows again; a refused cursor reads the first
     * page again, sized to what is held, and paging works after.
     */
    @Test
    fun projectReadsNeverLandOutOfOrderAndARefusedCursorRecovers() {
        val scope = ProfileScope("g1", "default")
        val key = scope to "p1"
        val stored = listOf(ProjectInfo("p1", "Backend", "/srv/backend", false, listOf("/srv/backend")))
        withSingleThreadModel(storedProjects = stored, streamOnResume = false) { _, gateway, model ->
            gateway.projectTrees["g1/default"] = ProjectTree(listOf(projectNode("p1", "Backend", "/srv/backend", emptyList())), activeId = null)
            gateway.projectChats["g1/default/p1"] = listOf(summary("c", updated = 300u), summary("b", updated = 200u), summary("a", updated = 100u))
            fun ids(): List<String>? {
                val recent = model.chat.recent.value["g1"] ?: return null
                val view = chatListView(listOf(ChatListSource("g1", recent, true, null)), emptyMap(), ChatListTab.Projects)
                return view.gateways["g1"]?.projects?.firstOrNull { it.profile.name == "default" }
                    ?.entries?.firstOrNull { it.project.id == "p1" }?.sessions?.map { it.sessionId }
            }
            fun reads() = gateway.calls("projectSessions")
            suspend fun until(what: String, condition: () -> Boolean) {
                repeat(400) {
                    if (condition()) return
                    delay(5)
                }
                fail("$what: reads ${reads()}, rows ${ids()}")
            }
            model.connections.first { it["g1"] == ConnectionState.Connected }
            model.chat.refresh("g1").join()
            model.chat.loadProjects(scope).join()
            until("the project listed") { ids() == emptyList<String>() }

            // Load older while the first read is on its way: nothing is sent.
            val first = CompletableDeferred<Unit>().also { gateway.projectGates += it }
            model.chat.showProjects(setOf(key)).join()
            until("the first read") { reads().size == 1 }
            model.chat.loadOlderProjectSessions(scope, "p1").join()
            assertEquals(1, reads().size)
            first.complete(Unit)
            until("the first page") { ids() == listOf("c", "b") }

            // A refresh during Load older goes out at once; the older page, answering last, is dropped.
            val older = CompletableDeferred<Unit>().also { gateway.projectGates += it }
            val olderRead = model.chat.loadOlderProjectSessions(scope, "p1")
            until("the older read") { reads().size == 2 }
            gateway.projectChats["g1/default/p1"] = listOf(summary("d", updated = 400u), summary("c", updated = 300u), summary("b", updated = 200u))
            gateway.emitGateway("g1", "sessions.changed", "{}")
            until("the refresh") { ids() == listOf("d", "c", "b") }
            older.complete(Unit)
            olderRead.join()
            assertEquals("the superseded older page is not appended", listOf("d", "c", "b"), ids())
            assertEquals(listOf("projectSessions p1 - -", "projectSessions p1 2 -", "projectSessions p1 - 25"), reads())

            // Off screen when the lists move: not read then, read when it shows again.
            model.chat.showProjects(emptySet()).join()
            gateway.projectChats["g1/default/p1"] = (1..30).map { summary("c$it", updated = (1000 - it).toULong()) }
            model.chat.refresh("g1").join()
            model.chat.loadProjects(scope).join()
            assertEquals(3, reads().size)
            model.chat.showProjects(setOf(key)).join()
            until("read when shown again") { ids()?.size == 25 }
            assertEquals("projectSessions p1 - 25", reads().last())

            // A refused cursor: the first page is read again, sized to what is held; then paging works.
            gateway.refusedCursors += "25"
            model.chat.loadOlderProjectSessions(scope, "p1").join()
            assertEquals(listOf("projectSessions p1 25 -", "projectSessions p1 - 25"), reads().takeLast(2))
            gateway.refusedCursors.clear()
            model.chat.loadOlderProjectSessions(scope, "p1").join()
            until("paged after the refused cursor (the fake's page is 2)") { ids()?.size == 27 }
            assertEquals("projectSessions p1 25 -", reads().last())
        }
    }

    // MARK: - Phase A3 Pass 2: Search, session actions, projects management, Archived Chats & Export

    @Test
    fun destructiveActionsWaitForConfirmation() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val ref = SessionRef("g1", "s1")
            val target = requireNotNull(model.chat.focusedTarget)
            assertEquals("S1", target.title)

            model.chat.requestDeleteFocusedSession()
            val pending = requireNotNull(model.chat.pendingConfirmation.value)
            assertTrue(pending.isDestructive)
            assertEquals("Delete “S1”?", pending.heading)
            assertTrue(gateway.calls("deleteSession").isEmpty())

            model.chat.requestCompressFocusedSession()
            model.chat.requestUndoFocusedSession()
            assertTrue(gateway.calls("compressSession").isEmpty() && gateway.calls("undoTurns").isEmpty())

            model.chat.requestConfirmation(PendingConfirmation.Action.DeleteSession(target))
            model.chat.confirm(requireNotNull(model.chat.pendingConfirmation.value))
            assertNull(model.chat.pendingConfirmation.value)
            assertEquals(listOf("deleteSession s1"), gateway.calls("deleteSession"))
            assertNull(model.chat.sessions.value[ref])
            assertNull(model.chat.selected.value)
            assertEquals("Deleted “S1”.", model.chat.lastNotice.value)
        }
    }

    @Test
    fun deletingASessionAlreadyGoneClosesItsTabsAndRow() {
        val initialRows = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(summary("s1", title = "Gone")),
                error = null,
            ),
        )
        withSingleThreadModel(initialSidebar = initialRows, streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 1 }
            gateway.resumeTitle = "S1"
            model.chat.openSession("g1", "s1", "default", "Gone").join()
            val ref = SessionRef("g1", "s1")
            gateway.deleteAbsent = true
            model.chat.delete(model.chat.target(ref, "default", "Gone"))
            assertNull(model.chat.lastError.value)
            assertNull(model.chat.selected.value)
            assertNull(model.chat.sessions.value[ref])
            assertEquals(0, model.chat.recent.value["g1"]?.rawGroups?.first()?.sessions?.size)
            // The resumed snapshot's title (S1) takes precedence over the stale sidebar fallback.
            assertEquals("“S1” was already deleted on the gateway.", model.chat.lastNotice.value)
        }
    }

    @Test
    fun renameUpdatesTheTabAndTheRowAndReportsFailures() {
        val initialRows = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(summary("s1", title = "Old")),
                error = null,
            ),
        )
        withSingleThreadModel(initialSidebar = initialRows, streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 1 }
            model.chat.openSession("g1", "s1", "default", "Old").join()
            val ref = SessionRef("g1", "s1")
            val target = model.chat.target(ref, "default", "Old")
            val ok = model.chat.rename(target, "  New name ")
            assertTrue(ok)
            assertEquals(listOf("renameSession s1 New name"), gateway.calls("renameSession"))
            assertEquals("New name", model.chat.sessions.value[ref]?.marks?.value?.title)
            assertEquals("New name", model.chat.recent.value["g1"]?.rawGroups?.first()?.sessions?.first()?.title)

            gateway.fail["renameSession"] = HermesException.Refused("revision_conflict", "x")
            val failed = model.chat.commitRename(
                RenameRequest.Session(model.chat.target(ref, "default", null)),
                "Again",
            )
            assertFalse(failed)
            assertEquals("Someone else changed this session first. Try again.", model.chat.lastError.value)
            assertTrue(model.chat.busySessions.value.isEmpty())
        }
    }

    @Test
    fun archiveRemovesTheRowAndRestoreFromSearchClearsTheBadge() {
        val initialRows = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(summary("s1", title = "Plan")),
                error = null,
            ),
        )
        withSingleThreadModel(initialSidebar = initialRows, streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 1 }
            gateway.searchHits["g1/default"] = listOf(hit("s1", title = "Plan", archived = true))
            val target = model.chat.target(SessionRef("g1", "s1"), "default", "Plan")
            model.chat.setArchived(target, true)
            assertEquals(0, model.chat.recent.value["g1"]?.rawGroups?.first()?.sessions?.size)
            assertEquals("Archived “Plan”.", model.chat.lastNotice.value)

            model.chat.search("plan")
            eventually { model.chat.searchResults.value["g1"]?.value != null }
            model.chat.setArchived(target, false)
            assertEquals(false, model.chat.searchResults.value["g1"]?.value?.first()?.archived)
            assertEquals(
                listOf("setSessionArchived s1 true", "setSessionArchived s1 false"),
                gateway.calls("setSessionArchived"),
            )
        }
    }

    @Test
    fun branchOpensTheBranchInANewTab() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val ref = SessionRef("g1", "s1")
            model.chat.branch(requireNotNull(model.chat.focusedTarget), throughRowId = 41L)
            assertEquals(listOf("branchSession s1 through=41"), gateway.calls("branchSession"))
            assertEquals("branch-1", model.chat.selected.value?.ref?.sessionId)
            assertEquals(2, model.chat.sessions.value.size)
            assertNotNull(model.chat.sessions.value[ref])
        }
    }

    @Test
    fun branchFromAMessageForksThroughItsRowAndOpensTheBranch() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            gateway.resumeRowId = 41L
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val session = requireNotNull(model.chat.selected.value)
            val message = session.transcript.value.entries.filterIsInstance<ChatMessage>().single()
            assertEquals(
                listOf(ChatMessageAction.COPY, ChatMessageAction.REWIND, ChatMessageAction.BRANCH),
                messageActions(message, session.transcript.value.isIdleForHistory(running = false, editing = false), connected = true),
            )

            model.chat.launchBranchFrom(session, message).join()
            assertEquals(listOf("branchSession s1 through=41"), gateway.calls("branchSession"))
            assertEquals("branch-1", model.chat.selected.value?.ref?.sessionId)
            assertNotNull(model.chat.sessions.value[session.ref])
        }
    }

    @Test
    fun rewindToHereAsksFirstAndTheConfirmationRewindsToThatRow() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            gateway.resumeRowId = 41L
            gateway.resumeText = "x".repeat(100)
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val session = requireNotNull(model.chat.selected.value)
            val message = session.transcript.value.entries.filterIsInstance<ChatMessage>().single()

            model.chat.requestRewindFrom(session, message)
            val pending = requireNotNull(model.chat.pendingConfirmation.value)
            assertEquals(
                PendingConfirmation.Action.Rewind(model.chat.target(session.ref, "default"), 41L, "x".repeat(60)),
                pending.action,
            )
            assertTrue(gateway.calls("rewindSession").isEmpty())

            // The confirmation reads its own action: clearing the pending item first must not lose it.
            model.chat.confirm(pending)
            assertNull(model.chat.pendingConfirmation.value)
            assertEquals(listOf("rewindSession s1 41"), gateway.calls("rewindSession"))
        }
    }

    @Test
    fun rewindAndBranchFromAMessageDoNothingWhileTheTurnRunsOrWithoutARow() {
        withSingleThreadModel(streamOnResume = true) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            gateway.resumeRowId = 41L
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val session = requireNotNull(model.chat.selected.value)
            val message = session.transcript.value.entries.filterIsInstance<ChatMessage>().single()
            assertTrue(session.state.isRunning)

            model.chat.requestRewindFrom(session, message)
            model.chat.launchBranchFrom(session, message).join()
            assertNull(model.chat.pendingConfirmation.value)
            assertTrue(gateway.calls("branchSession").isEmpty())

            gateway.emit(session.ref, SessionEvent.MessageComplete("Still here", "complete", null, null, null, null, null))
            eventually { !session.state.isRunning }
            model.chat.requestRewindFrom(session, message.copy(rowId = null))
            model.chat.launchBranchFrom(session, message.copy(rowId = null)).join()
            assertNull(model.chat.pendingConfirmation.value)
            assertTrue(gateway.calls("branchSession").isEmpty())

            model.chat.requestRewindFrom(session, message)
            assertEquals(41L, (model.chat.pendingConfirmation.value?.action as PendingConfirmation.Action.Rewind).rowId)
        }
    }

    @Test
    fun theContextBreakdownLoadsFailsWithARetryThatAsksAgain() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val ref = SessionRef("g1", "s1")
            assertNull(model.chat.contextBreakdowns.value[ref])

            gateway.fail["contextBreakdown"] = HermesException.Unavailable("bad gateway")
            model.chat.loadContextBreakdown(ref)
            assertTrue(model.chat.contextBreakdowns.value[ref]?.error.orEmpty().contains("bad gateway"))
            assertEquals(1, gateway.calls("contextBreakdown").size)

            gateway.fail.remove("contextBreakdown")
            model.chat.loadContextBreakdown(ref)
            assertEquals(gateway.breakdown, model.chat.contextBreakdowns.value[ref]?.value)
            assertEquals(listOf("contextBreakdown g1 s1 default", "contextBreakdown g1 s1 default"), gateway.calls("contextBreakdown"))
        }
    }

    @Test
    fun planUsageLoadsAndAnUnavailableAccountIsAnAnswerNotAnError() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            val scope = ProfileScope("g1", "default")
            gateway.fail["usageBars"] = HermesException.Unavailable("bad gateway")
            model.chat.loadUsage(scope)
            assertTrue(model.chat.usage.value[scope]?.error.orEmpty().contains("bad gateway"))

            gateway.fail.remove("usageBars")
            model.chat.loadUsage(scope)
            assertTrue(requireNotNull(model.chat.usage.value[scope]?.value).hasBars)

            gateway.usage = gateway.usage.copy(available = false, planBar = null)
            model.chat.loadUsage(scope)
            val unavailable = requireNotNull(model.chat.usage.value[scope]?.value)
            assertFalse(unavailable.hasBars)
            assertEquals(listOf("usageBars g1 default", "usageBars g1 default", "usageBars g1 default"), gateway.calls("usageBars"))
        }
    }

    @Test
    fun undoRewindCompressAndBranchDropTheReadingSoTheNextLookAsksAgain() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            gateway.resumeRowId = 41L
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val ref = SessionRef("g1", "s1")
            val target = requireNotNull(model.chat.focusedTarget)
            val actions = listOf<suspend () -> Unit>(
                { model.chat.undo(target) },
                { model.chat.rewind(target, 41L) },
                { model.chat.compress(target) },
                { model.chat.branch(target, 41L) },
            )
            for (act in actions) {
                model.chat.loadContextBreakdown(ref)
                assertNotNull(model.chat.contextBreakdowns.value[ref]?.value)
                act()
                assertNull(model.chat.contextBreakdowns.value[ref])
            }
            assertEquals(4, gateway.calls("contextBreakdown").size)
        }
    }

    @Test
    fun aReadingStartedBeforeTheContextChangedIsNeverShownAndTheContextIsReadAgain() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val ref = SessionRef("g1", "s1")
            val before = gateway.breakdown
            val after = before.copy(contextUsed = 4_000uL, contextPercent = 2u)
            val gate = CompletableDeferred<Unit>()
            gateway.contextGate = gate
            val reading = model.chat.launchLoadContextBreakdown(ref)
            eventually { gateway.calls("contextBreakdown").size == 1 }
            // The turn that filled the window is undone while the first reading is still on its way.
            gateway.breakdown = after
            model.chat.undo(requireNotNull(model.chat.focusedTarget))
            assertNull(model.chat.contextBreakdowns.value[ref])
            gate.complete(Unit)
            reading.join()
            assertEquals(after, model.chat.contextBreakdowns.value[ref]?.value)
            assertEquals(2, gateway.calls("contextBreakdown").size)
        }
    }

    @Test
    fun aChatsOwnShowReasoningIsReadAndSetOnItsSessionAndGoesBackWhenRefused() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val session = requireNotNull(model.chat.selected.value)
            // Unknown until the chat's menu asks its gateway.
            assertNull(model.chat.showReasoning.value[session.ref])
            model.chat.loadShowReasoning(session).join()
            assertEquals(false, model.chat.showReasoning.value[session.ref])
            assertEquals(listOf("sessionShowReasoning s1 default"), gateway.calls("sessionShowReasoning"))

            model.chat.setShowReasoning(session, true).join()
            assertEquals(true, model.chat.showReasoning.value[session.ref])
            assertEquals(listOf("setSessionShowReasoning s1 default true"), gateway.calls("setSessionShowReasoning"))

            // Refused: the toggle goes back and the chat says why.
            gateway.fail["showReasoning"] = HermesException.Unavailable("bad gateway")
            model.chat.setShowReasoning(session, false).join()
            assertEquals(true, model.chat.showReasoning.value[session.ref])
            assertNotNull(model.chat.lastError.value)
        }
    }

    @Test
    fun retryUnderTheNewestReplySendsTheRetryCommandOnlyWhenItApplies() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            gateway.resumeRowId = 41L
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val session = requireNotNull(model.chat.selected.value)
            val user = session.transcript.value.entries.filterIsInstance<ChatMessage>().single()
            // A user message never offers Retry; nothing is undone.
            model.chat.launchRetryFrom(session, user).join()
            assertTrue(gateway.calls("undoTurns").isEmpty())

            gateway.emit(session.ref, SessionEvent.MessageStart("t1"))
            gateway.emit(session.ref, SessionEvent.MessageComplete("Answer", "complete", null, null, null, null, null))
            eventually { !session.state.isRunning && session.transcript.value.entries.any { it is ChatMessage && it.text == "Answer" } }
            val reply = session.transcript.value.entries.filterIsInstance<ChatMessage>().last()
            assertEquals(reply.id, TimelineItem.newestReplyId(session.transcript.value.entries))
            // Streamed here, it has no row id yet: Retry, but not Branch.
            assertEquals(
                listOf(ChatMessageAction.COPY, ChatMessageAction.RETRY),
                messageActions(reply, idle = true, connected = true, newestReply = true),
            )
            assertEquals(listOf(ChatMessageAction.COPY), messageActions(reply, idle = false, connected = true, newestReply = true))
            model.chat.launchRetryFrom(session, reply).join()
            eventually { gateway.calls("undoTurns").isNotEmpty() }
        }
    }

    @Test
    fun aTodoUpdatedEventPublishesTheListAndAnEmptyOneClearsIt() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val session = requireNotNull(model.chat.selected.value)
            assertTrue(session.transcript.value.todos.isEmpty())

            val todos = listOf(
                TodoItem("1", "Read", "completed"), TodoItem("2", "Write", "in_progress"), TodoItem("3", "Ship", "pending"),
            )
            gateway.emit(session.ref, SessionEvent.TodoUpdated(todos))
            eventually { session.transcript.value.todos == todos }
            assertEquals(TodoListProgress(1u, 3u, 1u), todoProgress(session.transcript.value.todos))

            gateway.emit(session.ref, SessionEvent.TodoUpdated(emptyList()))
            eventually { session.transcript.value.todos.isEmpty() }
        }
    }

    @Test
    fun blockedRetryKeepsTheUndoneMessageAndExistingDraft() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val session = requireNotNull(model.chat.selected.value)
            session.editDraft("Later")
            session.outgoing.blocked = true
            model.chat.retry(requireNotNull(model.chat.focusedTarget))
            assertEquals(listOf("undoTurns s1 1"), gateway.calls("undoTurns"))
            assertTrue(gateway.calls("submitPrompt").isEmpty())
            assertEquals("Later\nthe undone message", session.draft.value)
            assertEquals("Couldn't resend; the message was undone.", model.chat.lastNotice.value)
        }
    }

    @Test
    fun failedRetryRestoresDraftOnDefiniteRefusalAndNotOnAmbiguousError() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val session = requireNotNull(model.chat.selected.value)
            model.chat.stageAttachment(requireNotNull(model.chat.beginAttachmentPick(session))) {
                picked("later.txt", "text/plain")
            }.join()
            session.editDraft("Later")
            gateway.fail["submitPrompt"] = HermesException.Refused("session_busy", "busy")
            model.chat.retry(requireNotNull(model.chat.focusedTarget))
            assertEquals("Later\nthe undone message", session.draft.value)
            assertEquals(1, session.outgoing.items.size)
            assertEquals("Couldn't resend; the message was undone.", model.chat.lastNotice.value)

            session.editDraft("")
            gateway.fail["submitPrompt"] = HermesException.Connection("socket dropped")
            model.chat.retry(requireNotNull(model.chat.focusedTarget))
            assertEquals("", session.draft.value)
        }
    }

    @Test
    fun retargetedRetryKeepsUndoneTextForOriginalSessionAndClearsOnDelete() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val ref = SessionRef("g1", "s1")
            gateway.onResume = { sid ->
                if (sid == "s1") {
                    gateway.onResume = null
                    model.chat.retargetSession(ref, to = "s2", title = null)
                }
            }
            model.chat.retry(requireNotNull(model.chat.focusedTarget))
            assertTrue(gateway.submitted.isEmpty())
            assertEquals(SessionRef("g1", "s2"), model.chat.selected.value?.ref)
            assertEquals("", model.chat.selected.value?.draft?.value)
            assertEquals("Couldn't resend; the message was undone.", model.chat.lastNotice.value)

            gateway.onResume = { sid ->
                if (sid == "s1") {
                    gateway.onResume = null
                    model.chat.sessions.value[ref]?.editDraft("New draft")
                }
            }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val reopened = requireNotNull(model.chat.sessions.value[ref])
            assertEquals("New draft\nthe undone message", reopened.draft.value)
            assertTrue(
                reopened.transcript.value.entries.any { it is Notice && it.text == "Couldn't resend; the message was undone." },
            )

            // Deleting a session with a stashed retry draft drops it.
            gateway.onResume = { sid ->
                if (sid == "s1") {
                    gateway.onResume = null
                    model.chat.closeSessionLocal(ref)
                }
            }
            model.chat.retry(requireNotNull(model.chat.focusedTarget))
            model.chat.delete(SessionTarget(ref, "default", "S1"))
            model.chat.openSession("g1", "s1", "default", "S1").join()
            assertEquals("", model.chat.sessions.value[ref]?.draft?.value)
        }
    }

    @Test
    fun undoPutsTheMessageBackInTheComposerAndReloads() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val ref = SessionRef("g1", "s1")
            model.chat.requestConfirmation(PendingConfirmation.Action.Undo(requireNotNull(model.chat.focusedTarget)))
            model.chat.confirm(requireNotNull(model.chat.pendingConfirmation.value))
            assertEquals(listOf("undoTurns s1 1"), gateway.calls("undoTurns"))
            assertEquals(2, gateway.calls("resumeSession").size)
            assertEquals("the undone message", model.chat.sessions.value[ref]?.draft?.value)
            assertEquals(ref, model.chat.composerFocusRequest.value)

            gateway.rewound = RewindOutcome("nothing", 0u, null, null)
            model.chat.undo(requireNotNull(model.chat.focusedTarget))
            assertEquals("Nothing to undo: the session has no user turn yet.", model.chat.lastNotice.value)
            assertEquals(2, gateway.calls("resumeSession").size)
        }
    }

    @Test
    fun rewindAndCompressNameTheirTargets() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.isNotEmpty() == true }
            gateway.resumeRowId = 41L
            gateway.resumeText = "hello"
            model.chat.openSession("g1", "s1", "default", "S1").join()
            val ref = SessionRef("g1", "s1")
            val row = model.chat.sessions.value[ref]?.transcript?.value?.entries
                ?.filterIsInstance<ChatMessage>()
                ?.firstOrNull()
                ?.rowId
            assertEquals(41L, row)

            val target = requireNotNull(model.chat.focusedTarget)
            model.chat.requestConfirmation(PendingConfirmation.Action.Rewind(target, rowId = 41L, preview = "hello"))
            assertTrue(model.chat.pendingConfirmation.value?.message?.contains("“hello”") == true)
            model.chat.confirm(requireNotNull(model.chat.pendingConfirmation.value))

            model.chat.requestConfirmation(PendingConfirmation.Action.Compress(target))
            assertTrue(model.chat.pendingConfirmation.value?.acceptsFocus == true)
            model.chat.confirm(requireNotNull(model.chat.pendingConfirmation.value), focus = " the API ")
            assertEquals(listOf("rewindSession s1 41"), gateway.calls("rewindSession"))
            assertEquals(listOf("compressSession s1 focus=the API"), gateway.calls("compressSession"))
        }
    }

    @Test
    fun searchTargetsOnlyTheListedGatewaysAndRerunsWhenTheyChange() {
        val sidebar = listOf(ProfileSessions(profile("default"), emptyList(), null))
        withSingleThreadModel(initialSidebar = sidebar, streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rawGroups?.isNotEmpty() == true }
            model.chat.search("single")
            eventually { model.chat.searchResults.value["g1"]?.value != null }
            assertEquals(listOf("searchSessions g1 default single"), gateway.calls("searchSessions"))

            model.chat.search("")
            model.addGateway(remoteGateway("g2", "ws://127.0.0.1:2/api/ws"))
            model.connections.first { it["g2"] == ConnectionState.Connected }
            model.chat.recent.first { it["g2"]?.rawGroups?.isNotEmpty() == true }

            model.chat.search("deploy")
            assertEquals(setOf("g1"), model.chat.searchResults.value.keys)
            eventually { model.chat.searchResults.value["g1"]?.value != null }
            assertEquals(listOf("searchSessions g1 default deploy"), gateway.calls("searchSessions").drop(1))

            model.selectGateway("g2")
            eventually { model.chat.searchResults.value["g2"]?.value != null }
            assertEquals(setOf("g2"), model.chat.searchResults.value.keys)
            assertEquals(listOf("searchSessions g2 default deploy"), gateway.calls("searchSessions g2"))

            model.chat.setShowAllGateways(true).join()
            eventually { model.chat.searchResults.value.values.count { it.value != null } == 2 }
            assertEquals(setOf("g1", "g2"), model.chat.searchResults.value.keys)
            assertEquals(
                setOf("searchSessions g1 default deploy", "searchSessions g2 default deploy"),
                gateway.calls("searchSessions").takeLast(2).toSet(),
            )
        }
    }

    @Test
    fun archivedChatsReadOnlyTheListedGateways() {
        val sidebar = listOf(ProfileSessions(profile("default"), emptyList(), null))
        withSingleThreadModel(initialSidebar = sidebar, streamOnResume = false) { _, gateway, model ->
            val home = ProfileScope("g1", "default")
            val office = ProfileScope("g2", "default")
            model.chat.recent.first { it["g1"]?.rawGroups?.isNotEmpty() == true }
            assertEquals(listOf(home), model.chat.archivedChatScopes)
            model.addGateway(remoteGateway("g2", "ws://127.0.0.1:2/api/ws"))
            model.connections.first { it["g2"] == ConnectionState.Connected }
            model.chat.recent.first { it["g2"]?.rawGroups?.isNotEmpty() == true }

            assertEquals(listOf(home), model.chat.archivedChatScopes)
            model.chat.reloadArchivedChats()
            assertEquals(listOf("archivedSessions g1 default"), gateway.calls("archivedSessions"))

            model.selectGateway("g2")
            eventually { model.activeGateway.value?.id == "g2" }
            assertEquals(listOf(office), model.chat.archivedChatScopes)
            model.chat.reloadArchivedChats()
            assertEquals(listOf("archivedSessions g1 default", "archivedSessions g2 default"), gateway.calls("archivedSessions"))

            model.chat.setShowAllGateways(true).join()
            assertEquals(setOf(home, office), model.chat.archivedChatScopes.toSet())
            model.chat.reloadArchivedChats()
            assertEquals(
                setOf("archivedSessions g1 default", "archivedSessions g2 default"),
                gateway.calls("archivedSessions").takeLast(2).toSet(),
            )
        }
    }

    @Test
    fun searchAsksEveryGatewayProfileAndShowsAFailureWithRetry() {
        val g1Rows = listOf(
            ProfileSessions(profile = profile("default"), sessions = emptyList(), error = null),
            ProfileSessions(profile = profile("work", isDefault = false), sessions = emptyList(), error = null),
        )
        withSingleThreadModel(initialSidebar = g1Rows, streamOnResume = false) { _, gateway, model ->
            gateway.searchHits["g1/default"] = listOf(hit("old", lastActive = 10u))
            gateway.searchHits["g1/work"] = listOf(hit("new", profile = "work", lastActive = 99u))
            gateway.searchFailures["g2"] = HermesException.Unavailable("Search reads the gateway's REST API")
            model.chat.recent.first { it["g1"]?.profiles?.size == 2 }
            model.addGateway(remoteGateway("g2", "ws://127.0.0.1:2/api/ws"))
            model.connections.first { it["g2"] == ConnectionState.Connected }
            model.chat.recent.first { it["g2"] != null }

            model.chat.setShowAllGateways(true).join()
            model.chat.search("deploy")
            assertTrue(model.chat.searchResults.value["g1"]?.isLoading == true)
            eventually {
                model.chat.searchResults.value["g1"]?.value != null &&
                    model.chat.searchResults.value["g2"]?.error != null
            }
            assertEquals(
                listOf("new", "old"),
                model.chat.searchResults.value["g1"]?.value?.map { it.sessionId },
            )
            assertEquals(
                setOf("searchSessions g1 default deploy", "searchSessions g1 work deploy"),
                gateway.calls("searchSessions g1").toSet(),
            )

            gateway.searchFailures.remove("g2")
            model.chat.retrySearch("g2").join()
            assertEquals(0, model.chat.searchResults.value["g2"]?.value?.size)

            model.chat.search("  ")
            assertTrue(model.chat.searchResults.value.isEmpty())
            assertFalse(model.chat.isSearching)
        }
    }

    @Test
    fun projectOperationsRefreshTheTreeAndNewSessionsStartInTheProjectFolder() {
        val scope = ProfileScope("g1", "default")
        val initialRows = listOf(
            ProfileSessions(profile = profile("default"), sessions = emptyList(), error = null),
        )
        val initialTree = ProjectTree(
            projects = listOf(
                projectNode("p1", "API", "/srv/api", emptyList()),
                projectNode("home", "Home", null, emptyList(), noProject = true),
            ),
            activeId = null,
        )
        withSingleThreadModel(initialSidebar = initialRows, streamOnResume = false) { _, gateway, model ->
            gateway.projectTrees["g1/default"] = initialTree
            model.chat.refresh("g1").join()
            model.connections.first { it["g1"] == ConnectionState.Connected }
            model.chat.loadSidebarSection(scope, ChatController.SidebarSection.Projects).join()
            eventually { model.chat.projectTrees.value[scope]?.value != null }
            assertEquals(listOf("p1"), model.chat.moveTargets(scope).map { it.id })

            val created = model.chat.createProject(scope, name = "Docs", folder = "/srv/docs", makeActive = true)
            assertTrue(created)
            assertEquals(listOf("createProject Docs /srv/docs active=true"), gateway.calls("createProject"))
            model.chat.setActiveProject(scope, projectId = "p1")
            model.chat.renameProject(scope, projectId = "p1", name = "API v2")
            model.chat.requestConfirmation(
                PendingConfirmation.Action.DeleteProject(scope, projectId = "p1", name = "API v2"),
            )
            assertTrue(gateway.calls("deleteProject").isEmpty())
            model.chat.confirm(requireNotNull(model.chat.pendingConfirmation.value))
            assertEquals(listOf("deleteProject p1"), gateway.calls("deleteProject"))
            assertTrue(gateway.calls("projectTree").size >= 5)

            model.chat.openSession("g1", "s1", "default", null).join()
            val ref = SessionRef("g1", "s1")
            model.chat.move(model.chat.target(ref, "default", null), model.chat.moveTargets(scope)[0])
            assertEquals(listOf("moveSessionToFolder s1 /srv/api"), gateway.calls("moveSessionToFolder"))

            model.chat.newSession(model.chat.moveTargets(scope)[0], scope).join()
            val projectDraft = requireNotNull(model.chat.selected.value)
            assertTrue(projectDraft.isLocalDraft)
            assertTrue(gateway.calls("createSession").isEmpty())
            model.chat.editDraft(projectDraft, "Hello project").join()
            model.chat.send(projectDraft).join()
            assertEquals(listOf("createSession g1 default cwd=/srv/api"), gateway.calls("createSession"))
        }
    }

    @Test
    fun detectedReposAreOfferedOnceAddedOnRequestAndTurnedDownReposStayGone() {
        val scope = ProfileScope("g1", "default")
        val initialRows = listOf(
            ProfileSessions(profile = profile("default"), sessions = emptyList(), error = null),
        )
        val initialProjects = listOf(
            ProjectInfo("p1", "API", "/w/api", false, listOf("/w/api")),
        )
        val initialDiscovered = listOf(
            DiscoveredRepo("/w/api", "api", 3u, 10uL),
            DiscoveredRepo("/w/site", "site", 1u, 30uL),
            DiscoveredRepo("/w/old", "old", 0u, null),
            DiscoveredRepo("/w/lab", "", 2u, 20uL),
        )
        withSingleThreadModel(
            initialSidebar = initialRows,
            storedProjects = initialProjects,
            discoveredRepos = initialDiscovered,
            streamOnResume = false,
        ) { _, gateway, model ->
            model.connections.first { it["g1"] == ConnectionState.Connected }
            model.chat.discoverSidebarRepos(scope).join()
            eventually { model.chat.repoSuggestions.value[scope] != null }
            assertEquals(
                listOf("/w/site", "/w/lab", "/w/old"),
                model.chat.repoSuggestions.value[scope]?.map { it.root },
            )
            assertEquals(listOf("discoverRepos default true"), gateway.calls("discoverRepos"))

            val suggestions = model.chat.repoSuggestions.value.getValue(scope)
            val site = suggestions[0]
            val lab = suggestions[1]
            val old = suggestions[2]
            val made = model.chat.addRepoProjects(scope, chosen = listOf(site, lab), skipped = listOf(old))
            assertEquals(2, made)
            assertEquals(
                listOf("createProject site /w/site active=false", "createProject lab /w/lab active=false"),
                gateway.calls("createProject"),
            )
            assertEquals(setOf("/w/old"), model.chat.dismissedRepoRoots(scope))
            assertEquals(emptyList<String>(), model.chat.repoSuggestions.value[scope]?.map { it.root })
            model.chat.scanRepos(scope)
            assertFalse(model.chat.repoSuggestions.value.getValue(scope).any { it.root == "/w/old" })
        }
    }

    @Test
    fun projectFoldersCanBeRemovedAndMadePrimaryAndProjectsArchivedAndRestored() {
        val scope = ProfileScope("g1", "default")
        val initialRows = listOf(
            ProfileSessions(profile = profile("default"), sessions = emptyList(), error = null),
        )
        val initialProjects = listOf(
            ProjectInfo("p1", "API", "/srv/api", false, listOf("/srv/api", "/srv/typo", "/srv/docs")),
        )
        withSingleThreadModel(
            initialSidebar = initialRows,
            storedProjects = initialProjects,
            streamOnResume = false,
        ) { _, gateway, model ->
            gateway.projectTrees["g1/default"] = ProjectTree(
                projects = listOf(projectNode("p1", "API", "/srv/api", emptyList())),
                activeId = null,
            )
            model.connections.first { it["g1"] == ConnectionState.Connected }
            model.chat.loadSidebarSection(scope, ChatController.SidebarSection.Projects).join()
            eventually { model.chat.storedProject(scope, "p1") != null }

            model.chat.removeProjectFolder(scope, projectId = "p1", path = "/srv/typo")
            assertEquals(listOf("/srv/api", "/srv/docs"), model.chat.storedProject(scope, "p1")?.folders)
            model.chat.setPrimaryProjectFolder(scope, projectId = "p1", path = "/srv/docs")
            assertEquals("/srv/docs", model.chat.storedProject(scope, "p1")?.primaryPath)
            assertEquals(listOf("removeProjectFolder p1 /srv/typo"), gateway.calls("removeProjectFolder"))
            assertEquals(listOf("setProjectPrimaryFolder p1 /srv/docs"), gateway.calls("setProjectPrimaryFolder"))

            model.chat.setProjectArchived(scope, projectId = "p1", name = "API", archived = true)
            assertEquals(listOf("p1"), model.chat.archivedProjects(scope).map { it.id })
            assertEquals("Archived the project “API”. Restore it from Archived Projects.", model.chat.lastNotice.value)
            model.chat.setProjectArchived(scope, projectId = "p1", name = "API", archived = false)
            assertTrue(model.chat.archivedProjects(scope).isEmpty())
            assertEquals(
                listOf("setProjectArchived p1 true", "setProjectArchived p1 false"),
                gateway.calls("setProjectArchived"),
            )

            gateway.fail["removeProjectFolder"] = HermesException.Rpc(5062, "no such project")
            model.chat.removeProjectFolder(scope, projectId = "p1", path = "/srv/docs")
            assertNotNull(model.chat.lastError.value)
            assertEquals(listOf("/srv/api", "/srv/docs"), model.chat.storedProject(scope, "p1")?.folders)
        }
    }

    @Test
    fun anExportIsSavedWhereTheUserPicks() {
        val initialRows = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(summary("s1", title = "Plan")),
                error = null,
            ),
        )
        withSingleThreadModel(initialSidebar = initialRows, streamOnResume = false) { _, gateway, model ->
            model.chat.recent.first { it["g1"]?.rows?.size == 1 }
            val saver = FakeFileSaver()
            model.chat.fileSaver = saver
            val target = model.chat.target(SessionRef("g1", "s1"), "default", null)
            model.chat.exportSession(target)
            assertEquals(listOf("exportSession s1 Plan"), gateway.calls("exportSession"))
            assertEquals(listOf("Plan-s1.json"), saver.saved.map { it.name })
            assertEquals("application/json", saver.saved.first().type)
            assertEquals("""{"session_id": "s1"}""", saver.saved.first().data.toString(Charsets.UTF_8))
            assertEquals("Session exported", model.chat.lastNotice.value)

            model.chat.clearNotice()
            saver.outcome = FileSaveOutcome.Cancelled
            model.chat.exportSession(target)
            assertNull(model.chat.lastNotice.value)
            assertNull(model.chat.lastError.value)

            saver.outcome = FileSaveOutcome.Failed("disk full")
            model.chat.exportSession(target)
            assertEquals("Could not export session: disk full", model.chat.lastError.value)

            gateway.fail["exportSession"] = HermesException.Unavailable("too large")
            model.chat.exportSession(target)
            assertEquals("Could not export session: too large", model.chat.lastError.value)
            assertEquals(3, saver.saved.size)
        }
    }

    @Test
    fun archivedChatsListEachProfileAndRestoreOrDeleteAfterConfirmation() {
        val initialRows = listOf(
            ProfileSessions(profile = profile("default"), sessions = emptyList(), error = null),
            ProfileSessions(profile = profile("work", isDefault = false), sessions = emptyList(), error = null),
        )
        val main = ProfileScope("g1", "default")
        val work = ProfileScope("g1", "work")
        withSingleThreadModel(initialSidebar = initialRows, streamOnResume = false) { _, gateway, model ->
            gateway.archivedRows[main] = listOf(
                summary("x1", title = "Old plan").copy(archived = true),
                summary("x2", title = "Older").copy(archived = true),
            )
            model.chat.recent.first { it["g1"]?.profiles?.size == 2 }
            assertEquals(listOf(main, work), model.chat.archivedChatScopes)
            model.chat.showArchivedChats()
            assertTrue(model.chat.archivedChatsShown.value)
            eventually {
                model.chat.archivedChats.value[main]?.value != null &&
                    model.chat.archivedChats.value[work]?.value != null
            }
            assertEquals(listOf("x1", "x2"), model.chat.archivedChats.value[main]?.value?.map { it.sessionId })
            assertEquals(0, model.chat.archivedChats.value[work]?.value?.size)

            model.chat.restoreArchivedChat(
                requireNotNull(model.chat.archivedChats.value[main]?.value?.first()),
                main,
            )
            assertEquals(listOf("setSessionArchived x1 false"), gateway.calls("setSessionArchived"))
            assertEquals(listOf("x2"), model.chat.archivedChats.value[main]?.value?.map { it.sessionId })

            model.chat.requestDeleteArchivedChat(
                requireNotNull(model.chat.archivedChats.value[main]?.value?.first()),
                main,
            )
            val pending = requireNotNull(model.chat.archivedDeletion.value)
            assertEquals("Permanently delete “Older”? This cannot be undone.", model.chat.archivedDeletionQuestion(pending))
            assertTrue(gateway.calls("deleteSession").isEmpty())
            // The dialog clears `archivedDeletion` as it closes, before the confirm coroutine runs.
            model.chat.dismissArchivedDeletion()
            model.chat.confirmArchivedDeletion(pending)
            assertEquals(listOf("deleteSession x2"), gateway.calls("deleteSession"))
            assertEquals(0, model.chat.archivedChats.value[main]?.value?.size)
            assertNull(model.chat.archivedDeletion.value)

            gateway.fail["archivedSessions"] = HermesException.Rpc(502, "bad gateway")
            model.chat.loadArchivedChats(work)
            val err = requireNotNull(model.chat.archivedChats.value[work]?.error)
            assertTrue(err.contains("bad gateway"))
            gateway.fail.remove("archivedSessions")
            model.chat.loadArchivedChats(work)
            assertEquals(0, model.chat.archivedChats.value[work]?.value?.size)
        }
    }

    // MARK: - Helpers

    @Test
    fun aZipGoesToAnAppChatAsAFile() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            val mime = chatAttachmentMime("site.zip", "application/zip")
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("site.zip", mime) }.join()
            chat.editDraft(session, "Unpack it").join()
            chat.send(session).join()
            eventually { gateway.attachmentPrompts.isNotEmpty() }
            assertEquals(listOf("attach g1 work new site.zip"), gateway.calls("attach"))
            assertEquals(listOf(Triple(session.ref, "work", "@file:site.zip\n\nUnpack it")), gateway.attachmentPrompts)
            assertEquals(listOf("data:application/octet-stream;base64,Zml4dHVyZQ=="), gateway.fileDataUrls)
        }
    }

    @Test
    fun normalSendStagesOnceAndUsesOriginalScopeAndExactReferences() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("photo.png", "image/png") }.join()
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("notes.txt", "text/plain") }.join()
            assertTrue(gateway.calls("attach").isEmpty())
            chat.editDraft(session, "Read both").join()
            val gate = CompletableDeferred<Unit>()
            gateway.uploadGate = gate
            val sending = chat.send(session)
            eventually { gateway.calls("attach").isNotEmpty() }
            chat.send(session).join()
            gate.complete(Unit)
            sending.join()
            assertEquals(listOf("attach g1 work new photo.png", "attach g1 work new notes.txt"), gateway.calls("attach"))
            assertEquals(listOf(Triple(session.ref, "work", "@file:notes.txt\n\nRead both")), gateway.attachmentPrompts)
            assertEquals(listOf(PromptAttachment("/staged/photo.png", "image/png")), gateway.promptParts)
            assertTrue(session.attachmentDraft.value.items.isEmpty())
            assertEquals("", session.draft.value)
            assertTrue(session.transcript.value.awaitingTurn)
            chat.launchInterrupt(session.ref).join()
            assertEquals(listOf("interrupt g1 work new"), gateway.calls("interrupt"))
            assertFalse(session.transcript.value.sending)
        }
    }

    @Test
    fun botShareDuringInFlightUploadStaysPendingUntilSendFinishes() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.openSession("g1", "stored", "work").join()
            val session = requireNotNull(chat.selected.value)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("first.png", "image/png") }.join()
            val gate = CompletableDeferred<Unit>()
            gateway.uploadGate = gate
            val sending = chat.send(session)
            eventually { gateway.calls("attach").size == 1 }
            val second = picked("second.txt", "text/plain")
            val payload = prepareSharePayload(listOf(RawShareItem(id = "doc-2", filename = "second.txt", mimeType = "text/plain", sizeBytes = 7u)), 0u)
            val share = PendingShare(id = "share-upload", payload = payload, stagedFiles = mapOf("doc-2" to second))
            val inbox = ShareInbox().apply { submit(share) }
            val bot = RosterBot("g1", "Test", ProfileSummary("work", "Work", false, null, null, canonicalSession = BotSession("stored", "stored", null, null, null, null, 1u, 1u)))
            chat.landShareInBotChat(bot, share, inbox).join()
            val retry = requireNotNull(inbox.pending.value)
            assertEquals(share.id, retry.id)
            assertFalse(retry.openingBot)
            assertNotNull(retry.openError)
            assertEquals(listOf("first.png"), session.attachmentDraft.value.items.map { it.name })
            assertTrue(second.file.exists())
            gate.complete(Unit)
            sending.join()
            assertEquals(1, gateway.attachmentPrompts.size)
            assertTrue(session.attachmentDraft.value.items.isEmpty())
            assertTrue(second.file.exists())
            chat.landShareInBotChat(bot, retry, inbox).join()
            assertNull(inbox.pending.value)
            assertEquals(listOf("second.txt"), session.attachmentDraft.value.items.map { it.name })
            assertTrue(second.file.exists())
            assertEquals(1, gateway.attachmentPrompts.size)
        }
    }

    @Test
    fun stagedChipsDescribeTheirFileForTheComposerTiles() {
        withSingleThreadModel { _, _, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            val photo = picked("photo.png", "image/png")
            val pdf = picked("report.pdf", "application/pdf").let { LocalChatAttachment(it.name, it.mime, it.file, pdfPages = 3) }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { photo }.join()
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("notes.txt", "text/plain") }.join()
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { pdf }.join()
            val (image, text, document) = session.attachmentDraft.value.items
            // Only an image offers its private copy as a thumbnail; every tile knows its size.
            assertEquals(ChatAttachmentChip("", "photo.png", ChatAttachmentChip.Stage.Ready, 0, 1, null, "image/png", 7, 0, photo.file), image.copy(id = ""))
            assertEquals(ChatAttachmentChip("", "notes.txt", ChatAttachmentChip.Stage.Ready, 0, 1, null, "text/plain", 7, 0, null), text.copy(id = ""))
            // In the gateway's own chat a PDF goes whole, as one file: its pages no longer count.
            assertEquals(ChatAttachmentChip("", "report.pdf", ChatAttachmentChip.Stage.Ready, 0, 1, null, "application/pdf", 7, 0, null), document.copy(id = ""))
        }
    }

    @Test
    fun aSentImageKeepsItsCopyForItsBubbleUntilTheChatCloses() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            val photo = picked("photo.png", "image/png")
            val notes = picked("notes.txt", "text/plain")
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { photo }.join()
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { notes }.join()
            chat.send(session).join()
            assertEquals(1, gateway.attachmentPrompts.size)

            // The bubble describes each file; only the image keeps its private copy, for its thumbnail.
            val message = session.transcript.value.entries.filterIsInstance<ChatMessage>().single { it.role == ChatMessage.Role.User }
            assertEquals(listOf("photo.png", "notes.txt"), message.attachments)
            assertEquals(
                listOf(SentAttachment("photo.png", "image/png", 7, 0, photo.file), SentAttachment("notes.txt", "text/plain", 7, 0, null)),
                message.sent,
            )
            assertTrue(photo.file.exists())
            eventually { !notes.file.exists() }

            chat.closeSession(session.ref)
            eventually { !photo.file.exists() }
        }
    }

    @Test
    fun delayedPickReadAndUploadCannotSendToAnotherSession() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.openSession("g1", "new", "work").join()
            val original = requireNotNull(chat.selected.value)
            original.createdHere = true
            val stale = requireNotNull(chat.beginAttachmentPick(original))
            chat.openSession("g1", original.ref.sessionId, "default").join()
            assertSame(original, chat.selected.value)
            chat.showRecent().join()
            chat.openSession("g1", original.ref.sessionId, "work").join()
            chat.stageAttachment(stale) { error("A stale picker must never read") }.join()
            assertTrue(original.attachmentDraft.value.items.isEmpty())

            val started = CompletableDeferred<Unit>()
            val reading = chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(original))) {
                started.complete(Unit)
                CompletableDeferred<LocalChatAttachment>().await()
            }
            started.await()
            chat.showRecent().join()
            reading.join()
            assertTrue(original.attachmentDraft.value.items.isEmpty())

            chat.openSession("g1", original.ref.sessionId, "work").join()
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(original))) { picked("photo.png", "image/png") }.join()
            val gate = CompletableDeferred<Unit>()
            gateway.uploadGate = gate
            val sending = chat.send(original)
            eventually { gateway.calls("attach").isNotEmpty() }
            chat.openSession("g1", "other", "default").join()
            val other = requireNotNull(chat.selected.value)
            gate.complete(Unit)
            sending.join()
            assertTrue(gateway.attachmentPrompts.isEmpty())
            assertTrue(other.attachmentDraft.value.items.isEmpty())
            assertEquals(listOf("photo.png"), original.attachmentDraft.value.items.map { it.name })
        }
    }

    @Test
    fun attachmentRefusalRetainsDraftAndRetryReusesConfirmedParts() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("photo.png", "image/png") }.join()
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("notes.txt", "text/plain") }.join()
            gateway.fail["notes.txt"] = HermesException.Unavailable("Gateway refused this file")
            chat.editDraft(session, "Keep this").join()
            chat.send(session).join()
            assertEquals("Keep this", session.draft.value)
            assertTrue(gateway.attachmentPrompts.isEmpty())
            assertTrue(session.attachmentDraft.value.items.last().error.orEmpty().contains("Gateway refused"))
            gateway.fail.remove("notes.txt")
            chat.send(session).join()
            assertEquals(1, gateway.calls("attach").count { it.endsWith("photo.png") })
            assertEquals(2, gateway.calls("attach").count { it.endsWith("notes.txt") })
            assertEquals(1, gateway.attachmentPrompts.size)
        }
    }

    @Test
    fun removalCancelsReadAndDeletesStagedFileWithoutUploading() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            val started = CompletableDeferred<Unit>()
            val reading = chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) {
                started.complete(Unit)
                CompletableDeferred<LocalChatAttachment>().await()
            }
            started.await()
            chat.removeAttachment(session, session.attachmentDraft.value.items.single().id).join()
            reading.join()
            val file = picked("notes.txt", "text/plain")
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { file }.join()
            chat.removeAttachment(session, session.attachmentDraft.value.items.single().id).join()
            assertFalse(file.file.exists())
            assertTrue(session.attachmentDraft.value.items.isEmpty())
            assertTrue(gateway.calls("attach").isEmpty())
        }
    }

    @Test
    fun attachmentPromptWithLostReceiptIsNeverResubmitted() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("notes.txt", "text/plain") }.join()
            gateway.fail["attachmentPrompt"] = HermesException.Timeout("prompt.submit")
            chat.send(session).join()
            chat.send(session).join()
            assertEquals(1, gateway.attachmentPrompts.size)
            assertEquals(1, gateway.calls("attach").size)
            assertTrue(session.attachmentDraft.value.blocked)
        }
    }

    @Test
    fun aMessagingChatsPdfPagesUploadInOrderAndRetryStartsAtTheFailedPage() {
        withSingleThreadModel(initialSidebar = telegramListing(), streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            val session = openTelegramChat(model)
            val source = picked("report.pdf", "application/pdf")
            val renders = mutableListOf<Int>()
            val pdf = LocalChatAttachment(source.name, source.mime, source.file, pdfPages = 10) { index, target ->
                renders += index
                target.writeText("fixture")
            }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { pdf }.join()
            // The gateway takes ten pictures a message; an eleventh is refused before any upload.
            val photo = picked("overflow.png", "image/png")
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { photo }.join()
            val rejected = session.attachmentDraft.value.items.last()
            assertTrue(rejected.error.orEmpty().contains("10"))
            assertFalse(photo.file.exists())
            chat.removeAttachment(session, rejected.id).join()

            gateway.fail["report-page2.png"] = HermesException.Refused("session_busy", "The session is busy")
            chat.send(session).join()
            assertEquals(1, session.attachmentDraft.value.items.single().uploaded)
            assertTrue(gateway.attachmentPrompts.isEmpty())
            gateway.fail.remove("report-page2.png")
            chat.send(session).join()
            assertEquals(listOf(0, 1) + (1..9).toList(), renders)
            assertEquals((1..10).map { PromptAttachment("/staged/report-page$it.png", "image/png") }, gateway.promptParts)
            assertEquals(1, gateway.attachmentPrompts.size)
            assertTrue(directory.root.listFiles().orEmpty().none { it.name.startsWith("chat-page-") })
            eventually { !pdf.file.exists() }
        }
    }

    @Test
    fun aPdfInTheGatewaysOwnChatGoesWholeAsAFile() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            val source = picked("report.pdf", "application/pdf")
            // Thirty pages: more than a message's pictures, but it goes as one file, never drawn.
            val pdf = LocalChatAttachment(source.name, source.mime, source.file, pdfPages = 30) { _, _ -> error("not drawn") }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { pdf }.join()
            chat.editDraft(session, "Summarise it").join()
            chat.send(session).join()

            assertNull(chat.lastError.value)
            assertEquals(listOf("attach g1 work new report.pdf"), gateway.calls("attach"))
            assertEquals(listOf("data:application/pdf;base64,Zml4dHVyZQ=="), gateway.fileDataUrls)
            assertEquals(listOf(Triple(session.ref, "work", "@file:report.pdf\n\nSummarise it")), gateway.attachmentPrompts)
            assertTrue(gateway.promptParts.isEmpty())
        }
    }

    @Test
    fun cancelledUploadReusesOrDetachesItsConfirmedImagesBeforeSending() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            val image = picked("photo.png", "image/png")
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { image }.join()
            val gate = CompletableDeferred<Unit>()
            gateway.uploadGate = gate
            val sending = chat.send(session)
            eventually { gateway.calls("attach").isNotEmpty() }
            chat.cancelComposerWork(session).join()
            gate.complete(Unit)
            sending.join()
            assertTrue(gateway.attachmentPrompts.isEmpty())
            gateway.fail["image.detach"] = HermesException.Timeout("image.detach")
            chat.removeAttachment(session, session.attachmentDraft.value.items.single().id).join()
            assertFalse(session.attachmentDraft.value.canSend)
            gateway.fail.remove("image.detach")
            chat.removeAttachment(session, session.attachmentDraft.value.items.single().id).join()
            assertTrue(session.attachmentDraft.value.items.isEmpty())
            assertFalse(image.file.exists())
            val expected = "image.detach g1 work new /staged/photo.png"
            assertEquals(listOf(expected, expected), gateway.calls("image.detach"))
        }
    }

    @Test
    fun gatewaySwitchOrDisconnectInvalidatesOutstandingPickAndUpload() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.openSession("g1", "new", "work").join()
            val original = requireNotNull(chat.selected.value)
            original.createdHere = true
            model.addGateway(remoteGateway("g2", "ws://127.0.0.1:2/api/ws"))
            model.selectGateway("g1")
            model.activeGateway.first { it?.id == "g1" }
            val stale = requireNotNull(chat.beginAttachmentPick(original))
            model.selectGateway("g2")
            model.activeGateway.first { it?.id == "g2" }
            chat.stageAttachment(stale) { error("Gateway change must invalidate the pick") }.join()
            assertTrue(original.attachmentDraft.value.items.isEmpty())

            model.selectGateway("g1")
            model.activeGateway.first { it?.id == "g1" }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(original))) { picked("photo.png", "image/png") }.join()
            val gate = CompletableDeferred<Unit>()
            gateway.uploadGate = gate
            val sending = chat.send(original)
            eventually { gateway.calls("attach").size == 1 }
            model.disconnect("g1")
            chat.openSession("g2", "new", "default").join()
            val other = requireNotNull(chat.selected.value)
            gate.complete(Unit)
            sending.join()
            assertEquals(SessionRef("g2", "new"), other.ref)
            assertTrue(gateway.attachmentPrompts.isEmpty())
            assertTrue(other.attachmentDraft.value.items.isEmpty())
            assertEquals(listOf("photo.png"), original.attachmentDraft.value.items.map { it.name })
        }
    }

    @Test
    fun promptRefusalRollsBackOptimisticMessageAndRetryKeepsConfirmedUpload() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("notes.txt", "text/plain") }.join()
            chat.editDraft(session, "Draft").join()
            gateway.fail["attachmentPrompt"] = HermesException.Refused("session_busy", "The session is busy")
            chat.send(session).join()
            assertTrue(session.transcript.value.entries.filterIsInstance<ChatMessage>().isEmpty())
            assertEquals("Draft", session.draft.value)
            assertTrue(session.attachmentDraft.value.canSend)
            gateway.fail.remove("attachmentPrompt")
            chat.send(session).join()
            assertEquals(1, gateway.calls("attach").size)
            assertEquals(listOf("Draft"), session.transcript.value.entries.filterIsInstance<ChatMessage>().map { it.text })
        }
    }

    @Test
    fun delayedAdmissionReceiptDoesNotRestoreBusyStateOrClearAnEditedDraft() {
        withSingleThreadModel(streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.openSession("g1", "new", "work").join()
            val original = requireNotNull(chat.selected.value)
            original.createdHere = true
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(original))) { picked("notes.txt", "text/plain") }.join()
            chat.editDraft(original, "First").join()
            val gate = CompletableDeferred<Unit>()
            gateway.promptGate = gate
            val sending = chat.send(original)
            eventually { gateway.attachmentPrompts.isNotEmpty() }
            chat.editDraft(original, "Another draft").join()
            chat.editDraft(original, "First").join()
            chat.openSession("g1", "other", "default").join()
            val other = requireNotNull(chat.selected.value)
            chat.editDraft(other, "Other profile's draft").join()
            model.disconnect("g1")
            eventually { other.state.needsResync }
            gate.complete(Unit)
            sending.join()
            assertFalse(original.transcript.value.sending)
            assertEquals("First", original.draft.value)
            assertTrue(original.attachmentDraft.value.items.isEmpty())
            assertEquals("Other profile's draft", other.draft.value)
            assertEquals(listOf(Triple(original.ref, "work", "@file:notes.txt\n\nFirst")), gateway.attachmentPrompts)
        }
    }

    @Test
    fun unconfirmedFileUploadCanBeRemovedButCannotBeRetried() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("notes.txt", "text/plain") }.join()
            gateway.fail["notes.txt"] = HermesException.Timeout("file.attach")
            chat.send(session).join()
            chat.send(session).join()
            assertEquals(1, gateway.calls("attach").size)
            assertTrue(gateway.attachmentPrompts.isEmpty())
            val entry = session.attachmentDraft.value.items.single()
            assertEquals(ChatAttachmentChip.Stage.UploadUnconfirmed, entry.stage)
            chat.removeAttachment(session, entry.id).join()
            assertTrue(session.attachmentDraft.value.items.isEmpty())
            assertTrue(session.attachmentDraft.value.canSend)
        }
    }

    @Test
    fun aMessagingChatRefusesOtherFilesBeforeAnyUploadAndKeepsChipsAndDraft() {
        withSingleThreadModel(initialSidebar = telegramListing(), streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            val session = openTelegramChat(model)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("photo.png", "image/png") }.join()
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("notes.txt", "text/plain") }.join()
            chat.editDraft(session, "Read both").join()
            chat.send(session).join()

            assertTrue(gateway.calls("attach").isEmpty())
            assertTrue(gateway.attachmentPrompts.isEmpty())
            assertTrue(gateway.submitted.isEmpty())
            assertEquals("Telegram chats take only images and PDFs, so notes.txt cannot be sent here.", chat.lastError.value)
            assertEquals(
                listOf("photo.png" to ChatAttachmentChip.Stage.Ready, "notes.txt" to ChatAttachmentChip.Stage.Ready),
                session.attachmentDraft.value.items.map { it.name to it.stage },
            )
            assertEquals("Read both", session.draft.value)
            assertFalse(session.attachmentDraft.value.preparingSend)
        }
    }

    @Test
    fun aChatItsPlatformClosedTakesNoMoreMessages() {
        withSingleThreadModel(initialSidebar = telegramListing(ended = true), streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            val session = openTelegramChat(model)
            assertEquals("Telegram", chat.closedOn(session.ref))
            chat.editDraft(session, "Still there?").join()
            chat.send(session).join()

            assertEquals("This chat is closed in Telegram; it takes no more messages.", chat.lastError.value)
            assertTrue(gateway.submitted.isEmpty())
            assertEquals("Still there?", session.draft.value)
        }
    }

    @Test
    fun aMessagingChatStillSendsImagesAndPdfs() {
        withSingleThreadModel(initialSidebar = telegramListing(), streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            val session = openTelegramChat(model)
            val source = picked("report.pdf", "application/pdf")
            val pdf = LocalChatAttachment(source.name, source.mime, source.file, pdfPages = 1) { _, target -> target.writeText("fixture") }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("photo.png", "image/png") }.join()
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { pdf }.join()
            chat.editDraft(session, "Look").join()
            chat.send(session).join()

            assertNull(chat.lastError.value)
            assertEquals(listOf("attach g1 default tg1 photo.png", "attach g1 default tg1 report-page1.png"), gateway.calls("attach"))
            assertEquals(1, gateway.attachmentPrompts.size)
            assertTrue(session.attachmentDraft.value.items.isEmpty())
        }
    }

    @Test
    fun aTextFileInAnAppChatStillUploadsOnce() {
        withSingleThreadModel { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "work", select = true).join()
            val session = requireNotNull(chat.selected.value)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { picked("notes.txt", "text/plain") }.join()
            chat.send(session).join()

            assertNull(chat.lastError.value)
            assertEquals(listOf("attach g1 work new notes.txt"), gateway.calls("attach"))
            assertEquals(1, gateway.attachmentPrompts.size)
        }
    }

    @Test
    fun aPdfStagedBeforeSidebarLoadsStillRendersPagesWhenSentInMessagingChat() {
        withSingleThreadModel(initialSidebar = emptyList(), streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            // Opened before the sidebar knows `tg1` is a Telegram chat (e.g. from a notification).
            chat.openSession("g1", "tg1", "default").join()
            val session = requireNotNull(chat.selected.value)
            assertNull(chat.messagingPlatform(session.ref))

            val source = picked("report.pdf", "application/pdf")
            val pdf = LocalChatAttachment(source.name, source.mime, source.file, pdfPages = 2) { _, target ->
                target.writeText("fixture")
            }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { pdf }.join()

            // Sidebar loads later, identifying `tg1` as Telegram; chip updates and send renders pages.
            gateway.sidebarRows = telegramListing()
            chat.refresh("g1").join()
            assertEquals("Telegram", chat.messagingPlatform(session.ref))
            assertEquals(2, session.attachmentDraft.value.items.single().pages)

            chat.send(session).join()
            assertNull(chat.lastError.value)
            assertEquals(
                listOf("attach g1 default tg1 report-page1.png", "attach g1 default tg1 report-page2.png"),
                gateway.calls("attach"),
            )
            assertEquals(1, gateway.attachmentPrompts.size)
        }
    }

    @Test
    fun aPasswordProtectedPdfGoesWholeInOwnChatButIsRefusedInMessagingChat() {
        withSingleThreadModel(initialSidebar = telegramListing(), streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.newSession("g1", profile = "default", select = true).join()
            val ownChat = requireNotNull(chat.selected.value)
            val lockedOwn = picked("locked.pdf", "application/pdf").let {
                LocalChatAttachment(
                    it.name, it.mime, it.file,
                    pdfError = "Could not open the PDF. It may be damaged or password-protected.",
                )
            }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(ownChat))) { lockedOwn }.join()
            chat.send(ownChat).join()
            assertNull(chat.lastError.value)
            assertEquals(listOf("attach g1 default new locked.pdf"), gateway.calls("attach"))

            val telegramChat = openTelegramChat(model)
            val lockedTg = picked("locked2.pdf", "application/pdf").let {
                LocalChatAttachment(
                    it.name, it.mime, it.file,
                    pdfError = "Could not open the PDF. It may be damaged or password-protected.",
                )
            }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(telegramChat))) { lockedTg }.join()
            val failedChip = telegramChat.attachmentDraft.value.items.single()
            assertEquals(ChatAttachmentChip.Stage.Failed, failedChip.stage)
            assertTrue(failedChip.error.orEmpty().contains("password-protected"))
        }
    }

    @Test
    fun sendingPdfWhileSidebarLoadIsBlockedWaitsAndUsesMessagingMode() {
        withSingleThreadModel(initialSidebar = telegramListing(), streamOnResume = false) { _, gateway, model ->
            val sidebarGate = CompletableDeferred<Unit>()
            gateway.sidebarGate = sidebarGate
            try {
                val chat = model.chat
                model.connections.first { it["g1"] == ConnectionState.Connected }
                eventually { gateway.calls("sidebar g1").isNotEmpty() }

                // Open Telegram session while sidebar is still blocked (e.g. from notification).
                chat.openSession("g1", "tg1", "default").join()
                val session = requireNotNull(chat.selected.value)
                assertNull(chat.messagingPlatform(session.ref))

                val source = picked("report.pdf", "application/pdf")
                val pdf = LocalChatAttachment(source.name, source.mime, source.file, pdfPages = 2) { _, target ->
                    target.writeText("fixture")
                }
                chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { pdf }.join()

                val sending = chat.send(session)
                eventually { session.attachmentDraft.value.preparingSend }
                assertTrue("Must not upload via file.attach before chat type is resolved", gateway.calls("attach").isEmpty())

                sidebarGate.complete(Unit)
                sending.join()

                assertNull(chat.lastError.value)
                assertEquals(
                    listOf("attach g1 default tg1 report-page1.png", "attach g1 default tg1 report-page2.png"),
                    gateway.calls("attach"),
                )
                assertTrue(gateway.fileDataUrls.isEmpty())
                assertEquals(1, gateway.attachmentPrompts.size)
            } finally {
                sidebarGate.complete(Unit)
            }
        }
    }

    @Test
    fun sendingPdfAfterSidebarFailureRetainsDraftWithoutGuessingFileAttach() {
        withSingleThreadModel(initialSidebar = telegramListing(), streamOnResume = false) { _, gateway, model ->
            gateway.fail["sidebar"] = HermesException.Unavailable("Sidebar unavailable")
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            eventually { chat.recent.value["g1"]?.error != null }

            chat.openSession("g1", "tg1", "default").join()
            val session = requireNotNull(chat.selected.value)
            val source = picked("report.pdf", "application/pdf")
            val pdf = LocalChatAttachment(source.name, source.mime, source.file, pdfPages = 2) { _, target ->
                target.writeText("fixture")
            }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { pdf }.join()
            chat.editDraft(session, "Read this").join()
            chat.send(session).join()

            assertTrue("Must not upload via file.attach when sidebar failed", gateway.calls("attach").isEmpty())
            assertTrue(gateway.attachmentPrompts.isEmpty())
            assertEquals("Read this", session.draft.value)
            assertEquals(1, session.attachmentDraft.value.items.size)
            assertFalse(session.attachmentDraft.value.preparingSend)
            assertNotNull(chat.lastError.value)

            // Same protection if REST messaging listing errored (messagingError != null) and session is absent.
            gateway.fail.remove("sidebar")
            gateway.sidebarRows = listOf(
                ProfileSessions(
                    profile = profile("default"),
                    sessions = listOf(summary("app", source = "gui", updated = 1500u)),
                    error = null,
                    messaging = emptyList(),
                    messagingError = "REST unavailable",
                ),
            )
            chat.refresh("g1").join()
            chat.send(session).join()
            assertTrue("Must not guess native when messagingError is set", gateway.calls("attach").isEmpty())
            assertEquals("Read this", session.draft.value)

            // Once sidebar succeeds, retry resolves Telegram and uploads page images cleanly.
            gateway.sidebarRows = telegramListing()
            chat.send(session).join()
            assertEquals(
                listOf("attach g1 default tg1 report-page1.png", "attach g1 default tg1 report-page2.png"),
                gateway.calls("attach"),
            )
            assertTrue(gateway.fileDataUrls.isEmpty())
            assertEquals(1, gateway.attachmentPrompts.size)
        }
    }

    @Test
    fun retryAfterPdfUploadModeSwitchClearsStaleFileUploadAndUploadsAllPages() {
        withSingleThreadModel(initialSidebar = telegramListing(), streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            val session = openTelegramChat(model)
            val source = picked("report.pdf", "application/pdf")
            val renderedPages = mutableListOf<Int>()
            val pdf = LocalChatAttachment(source.name, source.mime, source.file, pdfPages = 2) { index, target ->
                renderedPages += index
                target.writeText("fixture")
            }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { pdf }.join()

            // Simulate an entry whose previous attempt staged a whole-file upload before mode flipped to messaging.
            val entry = session.outgoing.items.single()
            entry.staged += AttachmentResult(emptyList(), "@file:report.pdf", "report.pdf", null)
            entry.stagedAsMessaging = false
            entry.stage = ChatAttachmentChip.Stage.Uploaded
            session.outgoing.publish()
            assertEquals(0, session.attachmentDraft.value.items.single().uploaded)

            chat.editDraft(session, "Look at both pages").join()
            chat.send(session).join()

            assertNull(chat.lastError.value)
            assertEquals(listOf(0, 1), renderedPages)
            assertEquals(
                listOf("attach g1 default tg1 report-page1.png", "attach g1 default tg1 report-page2.png"),
                gateway.calls("attach"),
            )
            assertEquals(listOf(Triple(session.ref, "default", "Look at both pages")), gateway.attachmentPrompts)
        }
    }

    @Test
    fun sidebarRefreshUpdatesPdfChipPageCountsOnBackgroundOpenSessions() {
        withSingleThreadModel(initialSidebar = emptyList(), streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            chat.openSession("g1", "tg1", "default").join()
            val tgSession = requireNotNull(chat.selected.value)
            val source = picked("report.pdf", "application/pdf")
            val pdf = LocalChatAttachment(source.name, source.mime, source.file, pdfPages = 3)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(tgSession))) { pdf }.join()
            assertEquals(0, tgSession.attachmentDraft.value.items.single().pages)

            // Switch away so `tgSession` is open in the background (not `_selected`).
            chat.openSession("g1", "other", "default").join()
            assertNotSame(tgSession, chat.selected.value)

            gateway.sidebarRows = telegramListing()
            chat.refresh("g1").join()
            assertEquals(3, tgSession.attachmentDraft.value.items.single().pages)
        }
    }

    @Test
    fun sendingPdfInOlderSessionOmittedFromLoadedSidebarRefusesFileAttach() {
        // Codex r2 #1: a clean, settled sidebar is bounded (30 recent / 100 messaging rows) and
        // does not prove an absent older session is native.
        withSingleThreadModel(initialSidebar = telegramListing(), streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            eventually { chat.recent.value["g1"]?.rawGroups?.isNotEmpty() == true && !chat.recent.value["g1"]!!.loading }

            // Open an older messaging session omitted from the settled truncated sidebar.
            chat.openSession("g1", "tg-older-101", "default").join()
            val session = requireNotNull(chat.selected.value)
            val source = picked("report.pdf", "application/pdf")
            val pdf = LocalChatAttachment(source.name, source.mime, source.file, pdfPages = 2) { _, target ->
                target.writeText("fixture")
            }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(session))) { pdf }.join()
            chat.editDraft(session, "Old thread PDF").join()
            chat.send(session).join()

            assertTrue("Must not guess native and call attachFile for omitted session", gateway.calls("attach").isEmpty())
            assertTrue(gateway.fileDataUrls.isEmpty())
            assertTrue(gateway.attachmentPrompts.isEmpty())
            assertEquals("Old thread PDF", session.draft.value)
            assertEquals(1, session.attachmentDraft.value.items.size)
            val err = requireNotNull(chat.lastError.value)
            assertTrue("Error should explain older session is outside loaded list, got: $err", err.contains("outside the loaded chat list"))
            assertFalse("Error must not falsely claim list has not loaded yet, got: $err", err.contains("not loaded yet"))
        }
    }

    @Test
    fun sendingPdfWithPersistentMessagingErrorShowsAccurateRestErrorAndPreservesKnownOwnChat() {
        // Claude r2 #1: persistent `messagingError` shows an accurate REST-failure message (not
        // "not loaded yet") when type is unknown, while a session opened from a known native
        // SessionSummary keeps its native mode across a later REST failure.
        val restErrorListing = listOf(
            ProfileSessions(
                profile = profile("default"),
                sessions = listOf(summary("app", source = "gui", updated = 1500u)),
                error = null,
                messaging = emptyList(),
                messagingError = "REST unavailable",
            ),
        )
        withSingleThreadModel(initialSidebar = restErrorListing, streamOnResume = false) { _, gateway, model ->
            val chat = model.chat
            model.connections.first { it["g1"] == ConnectionState.Connected }
            eventually { chat.recent.value["g1"]?.rawGroups?.firstOrNull()?.messagingError != null }

            // 1. Unknown older session opened by ID while `messagingError` persists -> accurate error.
            chat.openSession("g1", "older-unknown", "default").join()
            val unknownSession = requireNotNull(chat.selected.value)
            val source1 = picked("doc.pdf", "application/pdf")
            val pdf1 = LocalChatAttachment(source1.name, source1.mime, source1.file, pdfPages = 2)
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(unknownSession))) { pdf1 }.join()
            chat.send(unknownSession).join()

            assertTrue(gateway.calls("attach").isEmpty())
            val err = requireNotNull(chat.lastError.value)
            assertTrue("Error should report messaging list failure, got: $err", err.contains("loading messaging chats failed"))
            assertFalse("Error must not falsely say session list has not loaded yet, got: $err", err.contains("not loaded yet"))

            // 2. Older own chat opened via SessionSummary (e.g. Archived) carries positive native
            //    evidence so a PDF still sends as a file despite persistent `messagingError`.
            val archivedOwn = summary("older-own", source = "gui", updated = 900u)
            chat.open("g1", archivedOwn).join()
            val knownOwn = requireNotNull(chat.selected.value)
            val source2 = picked("manual.pdf", "application/pdf")
            val pdf2 = LocalChatAttachment(source2.name, source2.mime, source2.file, pdfPages = 2) { _, _ ->
                error("own chat PDF must upload whole, not render pages")
            }
            chat.stageAttachment(requireNotNull(chat.beginAttachmentPick(knownOwn))) { pdf2 }.join()
            chat.send(knownOwn).join()

            assertEquals(listOf("attach g1 default older-own manual.pdf"), gateway.calls("attach"))
            assertEquals(1, gateway.attachmentPrompts.size)
        }
    }

    private fun telegramListing(ended: Boolean = false) = listOf(
        ProfileSessions(
            profile = profile("default"),
            sessions = listOf(summary("app", source = "gui", updated = 1500u)),
            error = null,
            messaging = listOf(summary("tg1", source = "telegram", updated = 2000u, title = null).copy(messageCount = 4u, ended = ended)),
        ),
    )

    private suspend fun openTelegramChat(model: AppModel): ChatSession {
        model.connections.first { it["g1"] == ConnectionState.Connected }
        model.chat.recent.first { it["g1"]?.messaging?.isNotEmpty() == true }
        model.chat.open("g1", model.chat.messagingSections("g1").first().rows.first().session).join()
        val session = requireNotNull(model.chat.selected.value)
        assertEquals("Telegram", model.chat.messagingPlatform(session.ref))
        return session
    }

    private fun picked(name: String, mime: String): LocalChatAttachment {
        val file = java.io.File.createTempFile("pick-", ".tmp", directory.root).apply { writeText("fixture") }
        return LocalChatAttachment(name, mime, file)
    }

    private class FakeFileSaver : FileSaver {
        data class SavedFile(val data: ByteArray, val name: String, val type: String)
        val saved = mutableListOf<SavedFile>()
        var outcome: FileSaveOutcome = FileSaveOutcome.Saved("content://test/export.json")

        override suspend fun save(data: ByteArray, suggestedName: String, contentType: String): FileSaveOutcome {
            saved += SavedFile(data, suggestedName, contentType)
            return outcome
        }
    }

    private fun hit(
        sessionId: String,
        profile: String = "default",
        title: String? = null,
        lastActive: ULong = 0u,
        archived: Boolean = false,
    ) = SessionSearchHit(
        sessionId = sessionId,
        profile = profile,
        title = title,
        snippet = "…$sessionId…",
        role = "user",
        lastActive = lastActive,
        startedAt = null,
        model = null,
        source = null,
        messageCount = 2u,
        archived = archived,
    )

    private fun withSingleThreadModel(
        initialSidebar: List<ProfileSessions>? = null,
        initialResumeText: String = "History",
        streamOnResume: Boolean = true,
        storedTopicNames: List<TopicName> = emptyList(),
        storedCronJobs: List<CronJob> = emptyList(),
        storedProjects: List<ProjectInfo> = emptyList(),
        discoveredRepos: List<DiscoveredRepo> = emptyList(),
        sidebarTrace: SidebarTrace = SidebarTrace.None,
        block: suspend (MultiGatewayManager, ChatGateway, AppModel) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.root.absolutePath)
                manager.addGateway(remoteGateway("g1", "ws://127.0.0.1:1/api/ws"))
                val core = HermesClient(manager)
                val gateway = ChatGateway(
                    core = core,
                    initialSidebar = initialSidebar,
                    initialResumeText = initialResumeText,
                    streamOnResume = streamOnResume,
                    storedTopicNames = storedTopicNames,
                    storedCronJobs = storedCronJobs,
                    storedProjects = storedProjects,
                    discoveredRepos = discoveredRepos,
                )
                val model = AppModel(
                    manager, gateway, mainDispatcher = dispatcher, ioDispatcher = dispatcher, sidebarTrace = sidebarTrace,
                )
                try {
                    withTimeout(10_000) {
                        block(manager, gateway, model)
                    }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    /** Counts sidebar reads and groupings; [hold] blocks the next grouping on its own thread. */
    private class RecordingTrace : SidebarTrace {
        val requests = AtomicInteger()
        val sections = AtomicInteger()
        val projections = AtomicInteger()
        val threads = CopyOnWriteArrayList<Thread>()
        @Volatile var hold: CountDownLatch? = null

        override suspend fun <T> request(block: suspend () -> T): T {
            requests.incrementAndGet()
            return block()
        }

        override suspend fun <T> section(block: suspend () -> T): T {
            sections.incrementAndGet()
            return block()
        }

        override fun <T> project(block: () -> T): T {
            projections.incrementAndGet()
            threads += Thread.currentThread()
            hold?.let { latch ->
                hold = null
                latch.await(5, TimeUnit.SECONDS)
            }
            return block()
        }
    }

    private suspend fun eventually(condition: () -> Boolean) {
        repeat(400) {
            if (condition()) return
            delay(5)
        }
        assertTrue("Condition was not met before timeout", condition())
    }

    private fun profile(name: String, isDefault: Boolean = true) =
        ProfileSummary(name, null, isDefault, null, null)

    private fun summary(
        id: String,
        source: String? = "gui",
        updated: ULong = 2000u,
        profile: String = "default",
        pinned: Boolean = false,
        unread: Boolean = false,
        title: String? = id.uppercase(),
    ) = SessionSummary(
        sessionId = id,
        profile = profile,
        title = title,
        updatedAt = updated,
        startedAt = 1000u,
        messageCount = 2u,
        running = false,
        preview = "about $id",
        model = null,
        source = source,
        pinned = pinned,
        unread = unread,
    )

    private fun cronJob(id: String, name: String, deliveries: List<CronDelivery> = emptyList()) =
        CronJob(
            id = id,
            title = name,
            titleBase = name,
            state = "scheduled",
            enabled = true,
            schedule = "0 0 * * *",
            nextRunAt = null,
            lastRunAt = null,
            lastStatus = null,
            scriptOnly = false,
            deliveries = deliveries,
        )

    private fun projectNode(
        id: String,
        label: String,
        path: String?,
        sessions: List<String>,
        noProject: Boolean = false,
    ) = ProjectNode(
        id = id,
        label = label,
        path = path,
        color = null,
        icon = null,
        isAuto = false,
        isNoProject = noProject,
        sessionCount = sessions.size.toUInt(),
        lastActive = null,
        sessionIds = sessions,
    )

    private class ChatGateway(
        core: HermesClientInterface,
        initialSidebar: List<ProfileSessions>? = null,
        initialResumeText: String = "History",
        private val streamOnResume: Boolean = true,
        var storedTopicNames: List<TopicName> = emptyList(),
        var storedCronJobs: List<CronJob> = emptyList(),
        storedProjects: List<ProjectInfo> = emptyList(),
        var discoveredRepos: List<DiscoveredRepo> = emptyList(),
    ) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val submitted = mutableListOf<Pair<SessionRef, String>>()
        val attachmentPrompts = mutableListOf<Triple<SessionRef, String?, String>>()
        var promptParts = emptyList<PromptAttachment>()
        var uploadGate: CompletableDeferred<Unit>? = null
        var promptGate: CompletableDeferred<Unit>? = null
        val callLog = mutableListOf<String>()
        val fail = mutableMapOf<String, Exception>()
        var resumeText: String = initialResumeText
        var resumeTitle: String? = null
        var resumeRowId: Long = 1L
        var deleteAbsent = false
        var branched = "branch-1"
        var rewound = RewindOutcome("rewound", 1u, "the undone message", 7L)
        val searchHits = mutableMapOf<String, List<SessionSearchHit>>()
        val searchFailures = mutableMapOf<String, Exception>()
        val projectTrees = mutableMapOf<String, ProjectTree>()
        val archivedRows = mutableMapOf<ProfileScope, List<SessionSummary>>()
        private val initialStoredProjects: List<ProjectInfo> = storedProjects
        val storedProjectsByProfile = mutableMapOf<String, MutableList<ProjectInfo>>()
        private fun projectsFor(profile: String?): MutableList<ProjectInfo> =
            storedProjectsByProfile.getOrPut(profile ?: "default") { initialStoredProjects.toMutableList() }
        var sidebarGate: CompletableDeferred<Unit>? = null
        var projectGate: CompletableDeferred<Unit>? = null
        var sidebarRows: List<ProfileSessions> = initialSidebar ?: listOf(
            ProfileSessions(
                ProfileSummary("work", null, true, null, null),
                sessions = listOf(
                    SessionSummary("stored", "work", "Stored chat", 3u, null, 1u, true, null, null, "gui"),
                ),
                error = null,
                messaging = listOf(
                    SessionSummary("telegram", "work", "External chat", 5u, null, 1u, false, null, null, "telegram"),
                ),
            ),
            ProfileSessions(
                ProfileSummary("default", null, false, null, null),
                sessions = listOf(SessionSummary("open", "default", "Open chat", 4u, null, 1u, false, null, null, "gui")),
                error = null,
            ),
        )

        fun calls(prefix: String): List<String> = callLog.filter { it == prefix || it.startsWith("$prefix ") }

        var reasoningShown = false

        override suspend fun sessionShowReasoning(gatewayId: String, sessionId: String, profile: String?): Boolean {
            callLog += "sessionShowReasoning $sessionId ${profile ?: "-"}"
            fail["showReasoning"]?.let { throw it }
            return reasoningShown
        }

        override suspend fun setSessionShowReasoning(gatewayId: String, sessionId: String, profile: String?, shown: Boolean): Boolean {
            callLog += "setSessionShowReasoning $sessionId ${profile ?: "-"} $shown"
            fail["showReasoning"]?.let { throw it }
            reasoningShown = shown
            return shown
        }

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = Unit

        override suspend fun closeSession(gatewayId: String, sessionId: String) {
            callLog += "closeSession $gatewayId $sessionId"
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            callLog += "sidebar $gatewayId"
            fail["sidebar"]?.let { throw it }
            val snapshot = sidebarRows
            sidebarGate?.let { withContext(kotlinx.coroutines.NonCancellable) { it.await() } }
            return snapshot
        }

        override suspend fun listProfiles(gatewayId: String): List<ProfileSummary> =
            sidebarRows.map { it.profile }

        override suspend fun topicNames(gatewayId: String, profile: String?): List<TopicName> {
            callLog += "topicNames $gatewayId ${profile.orEmpty()}"
            return storedTopicNames
        }

        override suspend fun setTopicName(
            gatewayId: String,
            profile: String?,
            chatId: String,
            threadId: String,
            name: String,
        ): List<TopicName> {
            callLog += "setTopicName $gatewayId ${profile ?: "-"} $chatId $threadId [$name]"
            fail["setTopicName"]?.let { throw it }
            val kept = storedTopicNames.filterNot { it.chatId == chatId && it.threadId == threadId }
            storedTopicNames = if (name.isBlank()) kept else kept + TopicName(chatId, threadId, name.trim())
            return storedTopicNames
        }

        override suspend fun cronJobs(gatewayId: String, profile: String): List<CronJob> {
            callLog += "cronJobs $gatewayId $profile"
            return storedCronJobs
        }

        override suspend fun listProjects(gatewayId: String, profile: String?): List<ProjectInfo> {
            fail["listProjects"]?.let { throw it }
            val key = profile ?: "default"
            callLog += "listProjects $gatewayId $key"
            projectGate?.await()
            return projectsFor(key).toList()
        }

        /** "gateway/profile/project" → the project's own chats, newest first; absent: a gateway that cannot page them. */
        val projectChats = mutableMapOf<String, List<SessionSummary>>()

        /** The page a read without a limit gets (the core's default, smaller here). */
        var projectPageSize = 2

        /** Cursors the owner refuses (`InvalidCursorError`). */
        val refusedCursors = mutableSetOf<String>()

        /** Each read answers only once its gate (taken in call order) opens; the page is read at the call. */
        val projectGates = ArrayDeque<CompletableDeferred<Unit>>()

        override suspend fun projectSessions(
            gatewayId: String,
            profile: String?,
            projectId: String,
            cursor: String?,
            limit: UInt?,
        ): ProjectSessionsRead {
            fail["projectSessions"]?.let { throw it }
            callLog += "projectSessions $projectId ${cursor ?: "-"} ${limit ?: "-"}"
            val gate = projectGates.removeFirstOrNull()
            val rows = projectChats["$gatewayId/${profile ?: "default"}/$projectId"]
            val answer = when {
                rows == null -> ProjectSessionsRead.Unsupported
                cursor != null && cursor in refusedCursors -> ProjectSessionsRead.CursorRefused
                else -> {
                    val from = cursor?.toInt() ?: 0
                    val page = rows.drop(from).take(limit?.toInt() ?: projectPageSize)
                    val next = from + page.size
                    ProjectSessionsRead.Page(ProjectSessionsPage(page, next.takeIf { it < rows.size }?.toString(), next < rows.size))
                }
            }
            gate?.await()
            return answer
        }

        override suspend fun projectTree(gatewayId: String, profile: String?): ProjectTree {
            fail["projectTree"]?.let { throw it }
            val key = profile ?: "default"
            callLog += "projectTree $gatewayId $key"
            projectTrees["$gatewayId/$key"]?.let { return it }
            return ProjectTree(
                projects = projectsFor(key).filterNot { it.archived }.map {
                    ProjectNode(it.id, it.name, it.primaryPath, null, null, false, false, 0u, null, emptyList())
                },
                activeId = null,
            )
        }

        override suspend fun createProject(
            gatewayId: String,
            profile: String?,
            name: String,
            folder: String?,
            makeActive: Boolean,
        ): ProjectInfo? {
            fail["createProject"]?.let { throw it }
            callLog += "createProject $name ${folder ?: "-"} active=$makeActive"
            val made = ProjectInfo("p-new", name, folder, false, listOfNotNull(folder))
            projectsFor(profile).add(made)
            return made
        }

        override suspend fun renameProject(
            gatewayId: String,
            profile: String?,
            projectId: String,
            name: String,
        ): ProjectInfo? {
            fail["renameProject"]?.let { throw it }
            callLog += "renameProject $projectId $name"
            return ProjectInfo(projectId, name, null, false, emptyList())
        }

        override suspend fun addProjectFolder(
            gatewayId: String,
            profile: String?,
            projectId: String,
            path: String,
            primary: Boolean,
        ): ProjectInfo? {
            fail["addProjectFolder"]?.let { throw it }
            callLog += "addProjectFolder $projectId $path"
            return null
        }

        override suspend fun deleteProject(gatewayId: String, profile: String?, projectId: String) {
            fail["deleteProject"]?.let { throw it }
            callLog += "deleteProject $projectId"
        }

        override suspend fun discoverRepos(gatewayId: String, profile: String?, scan: Boolean): RepoDiscovery {
            fail["discoverRepos"]?.let { throw it }
            callLog += "discoverRepos ${profile ?: "-"} $scan"
            return RepoDiscovery(discoveredRepos, true)
        }

        private fun editStoredProject(
            profile: String?,
            projectId: String,
            transform: (ProjectInfo) -> ProjectInfo,
        ): ProjectInfo? {
            val list = projectsFor(profile)
            val index = list.indexOfFirst { it.id == projectId }
            if (index < 0) return null
            val updated = transform(list[index])
            list[index] = updated
            return updated
        }

        override suspend fun removeProjectFolder(
            gatewayId: String,
            profile: String?,
            projectId: String,
            path: String,
        ): ProjectInfo? {
            fail["removeProjectFolder"]?.let { throw it }
            callLog += "removeProjectFolder $projectId $path"
            return editStoredProject(profile, projectId) { project ->
                val remaining = project.folders.filterNot { it == path }
                val primary = if (project.primaryPath == path) remaining.firstOrNull() else project.primaryPath
                project.copy(primaryPath = primary, folders = remaining)
            }
        }

        override suspend fun setProjectPrimaryFolder(
            gatewayId: String,
            profile: String?,
            projectId: String,
            path: String,
        ): ProjectInfo? {
            fail["setProjectPrimaryFolder"]?.let { throw it }
            callLog += "setProjectPrimaryFolder $projectId $path"
            return editStoredProject(profile, projectId) { it.copy(primaryPath = path) }
        }

        override suspend fun setProjectArchived(
            gatewayId: String,
            profile: String?,
            projectId: String,
            archived: Boolean,
        ): List<ProjectInfo> {
            fail["setProjectArchived"]?.let { throw it }
            callLog += "setProjectArchived $projectId $archived"
            editStoredProject(profile, projectId) { it.copy(archived = archived) }
            return projectsFor(profile).toList()
        }

        override suspend fun setActiveProject(gatewayId: String, profile: String?, projectId: String?): String? {
            fail["setActiveProject"]?.let { throw it }
            callLog += "setActiveProject ${projectId ?: "-"}"
            return projectId
        }

        override suspend fun moveSessionToFolder(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            cwd: String,
        ): String {
            fail["moveSessionToFolder"]?.let { throw it }
            callLog += "moveSessionToFolder $sessionId $cwd"
            return cwd
        }

        override suspend fun searchSessions(
            gatewayId: String,
            profile: String?,
            query: String,
            limit: UInt,
        ): List<SessionSearchHit> {
            callLog += "searchSessions $gatewayId ${profile ?: "-"} $query"
            searchFailures[gatewayId]?.let { throw it }
            fail["searchSessions"]?.let { throw it }
            return searchHits["$gatewayId/${profile ?: "default"}"].orEmpty().filter { query.isNotEmpty() }
        }

        override suspend fun renameSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            title: String,
        ): SessionEditOutcome {
            fail["renameSession"]?.let { throw it }
            callLog += "renameSession $sessionId $title"
            return SessionEditOutcome(sessionId, 1, title, null, emptyList(), false)
        }

        override suspend fun setSessionArchived(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            archived: Boolean,
        ): SessionEditOutcome {
            fail["setSessionArchived"]?.let { throw it }
            callLog += "setSessionArchived $sessionId $archived"
            return SessionEditOutcome(sessionId, 1, null, archived, emptyList(), false)
        }

        override suspend fun deleteSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
        ): SessionEditOutcome {
            fail["deleteSession"]?.let { throw it }
            callLog += "deleteSession $sessionId"
            return SessionEditOutcome(sessionId, null, null, null, listOf(sessionId), deleteAbsent)
        }

        override suspend fun branchSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            throughMessageId: Long?,
            title: String?,
        ): BranchOutcome {
            fail["branchSession"]?.let { throw it }
            callLog += "branchSession $sessionId through=${throughMessageId?.toString() ?: "-"}"
            return BranchOutcome(sessionId, branched, "Branch", 2u)
        }

        override suspend fun compressSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            focus: String?,
        ): CompressOutcome {
            fail["compressSession"]?.let { throw it }
            callLog += "compressSession $sessionId focus=${focus ?: "-"}"
            return CompressOutcome(sessionId, sessionId, "compressed", 4u, emptyList())
        }

        override suspend fun rewindSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            targetMessageId: Long,
        ): RewindOutcome {
            fail["rewindSession"]?.let { throw it }
            callLog += "rewindSession $sessionId $targetMessageId"
            return rewound
        }

        override suspend fun undoTurns(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            turns: UInt,
        ): RewindOutcome {
            fail["undoTurns"]?.let { throw it }
            callLog += "undoTurns $sessionId $turns"
            return rewound
        }

        override suspend fun exportSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            title: String?,
        ): SessionExport {
            fail["exportSession"]?.let { throw it }
            callLog += "exportSession $sessionId ${title ?: "-"}"
            return SessionExport("${title ?: "session"}-$sessionId.json", """{"session_id": "$sessionId"}""")
        }

        override suspend fun archivedSessions(gatewayId: String, profile: String): List<SessionSummary> {
            fail["archivedSessions"]?.let { throw it }
            callLog += "archivedSessions $gatewayId $profile"
            return archivedRows[ProfileScope(gatewayId, profile)].orEmpty()
        }

        override suspend fun setSessionPinned(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            pinned: Boolean,
        ): SessionEditOutcome {
            fail["setSessionPinned"]?.let { throw it }
            callLog += "setSessionPinned $sessionId $pinned"
            return SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)
        }

        override suspend fun setSessionUnread(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            unread: Boolean,
        ): SessionEditOutcome {
            fail["setSessionUnread"]?.let { throw it }
            callLog += "setSessionUnread $sessionId $unread"
            return SessionEditOutcome(sessionId, 1, null, null, emptyList(), false)
        }

        override suspend fun createSession(gatewayId: String, profile: String?, options: CreateSessionOptions): SessionSnapshot {
            val suffix = options.cwd?.let { " cwd=$it" }.orEmpty()
            callLog += "createSession $gatewayId ${profile ?: "default"}$suffix"
            return snapshot("new", profile ?: "default")
        }

        var onResume: (suspend (String) -> Unit)? = null

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            callLog += "resumeSession $gatewayId $sessionId"
            onResume?.invoke(sessionId)
            assertTrue(includeMessages)
            val resolvedProfile = profile ?: "default"
            val ref = SessionRef(gatewayId, sessionId)
            if (streamOnResume) {
                emit(ref, SessionEvent.MessageStart(null))
                emit(ref, SessionEvent.Reasoning("thinking", "Thinking"))
                emit(ref, SessionEvent.MessageDelta("Still here"))
                yield() // Core callbacks may arrive while resume is waiting for the snapshot.
            }
            val row = TranscriptMessage("user", resumeText, null, null, null, null, null, resumeRowId, null)
            val title = when {
                streamOnResume -> "Stored chat"
                resumeTitle != null -> resumeTitle
                else -> null
            }
            return snapshot(sessionId, resolvedProfile).copy(
                messages = listOf(row),
                messageCount = 1u,
                info = if (title != null) emptySessionInfo.copy(title = title) else emptySessionInfo,
                running = streamOnResume,
            )
        }

        override suspend fun interrupt(gatewayId: String, sessionId: String, profile: String?) {
            callLog += "interrupt $gatewayId $profile $sessionId"
        }

        var breakdown = ContextBreakdown(
            categories = listOf(
                ContextCategory("system", "System prompt", "#336699", 3_000uL),
                ContextCategory("history", "Messages", "#996633", 9_300uL),
            ),
            contextUsed = 12_300uL, contextMax = 200_000uL, contextPercent = 6u, estimatedTotal = 12_300uL,
            contextEstimated = true, contextSource = "estimate", model = "claude-fable-5-1",
            files = listOf(ContextFile("AGENTS.md", "/repo/AGENTS.md", 400uL, true, "loaded")),
        )
        var usage = UsageBars(
            available = true, status = null, planName = "Pro", renewsDisplay = "Dec 1", totalSpendableDisplay = "$20",
            planBar = UsageBar("plan", "$12", "$20", "$8", 40L, 0.4), topupBar = null,
        )
        var contextGate: CompletableDeferred<Unit>? = null

        override suspend fun contextBreakdown(gatewayId: String, sessionId: String, profile: String?): ContextBreakdown {
            callLog += "contextBreakdown $gatewayId $sessionId ${profile ?: "-"}"
            // What the gateway knew when it was asked, whatever happens while the answer waits.
            val answer = breakdown
            contextGate?.await()
            fail["contextBreakdown"]?.let { throw it }
            return answer
        }

        override suspend fun usageBars(gatewayId: String, profile: String?): UsageBars {
            callLog += "usageBars $gatewayId ${profile ?: "-"}"
            fail["usageBars"]?.let { throw it }
            return usage
        }

        override suspend fun callRaw(gatewayId: String, method: String, paramsJson: String): String {
            assertEquals("image.detach", method)
            val params = SettingsJson.parse(paramsJson) as Map<*, *>
            callLog += "$method $gatewayId ${params["profile"]} ${params["session_id"]} ${params["path"]}"
            fail[method]?.let { throw it }
            return """{"detached":true,"count":0}"""
        }

        override suspend fun attachImage(
            gatewayId: String, sessionId: String, profile: String?, contentBase64: String, filename: String,
        ): AttachmentResult {
            callLog += "attach $gatewayId $profile $sessionId $filename"
            assertEquals("Zml4dHVyZQ==", contentBase64)
            uploadGate?.await()
            fail[filename]?.let { throw it }
            return AttachmentResult(listOf(PromptAttachment("/staged/$filename", "image/png")), null, filename, null)
        }

        val fileDataUrls = mutableListOf<String>()

        override suspend fun attachFile(
            gatewayId: String, sessionId: String, profile: String?, name: String, dataUrl: String,
        ): AttachmentResult {
            callLog += "attach $gatewayId $profile $sessionId $name"
            fileDataUrls += dataUrl
            val mime = when {
                name.endsWith(".txt") -> "text/plain"
                name.endsWith(".pdf") -> "application/pdf"
                else -> "application/octet-stream"
            }
            assertEquals("data:$mime;base64,Zml4dHVyZQ==", dataUrl)
            fail[name]?.let { throw it }
            return AttachmentResult(emptyList(), "@file:$name", name, null)
        }

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            if (attachments.isNotEmpty() || text.startsWith("@file:")) {
                attachmentPrompts += Triple(SessionRef(gatewayId, sessionId), profile, text)
                promptParts = attachments
                promptGate?.await()
                fail["attachmentPrompt"]?.let { throw it }
                return SubmitReceipt("admission", "queued", "submission", 1)
            }
            assertEquals("default", profile)
            fail["submitPrompt"]?.let { throw it }
            submitted += SessionRef(gatewayId, sessionId) to text
            return SubmitReceipt("admission", "queued", "submission", 1)
        }

        fun emit(ref: SessionRef, event: SessionEvent) =
            listener.onSessionEvent(ref.gatewayId, ref.sessionId, event)

        fun emitGateway(gatewayId: String, eventType: String, payloadJson: String) =
            listener.onGatewayEvent(gatewayId, eventType, payloadJson)

        private fun snapshot(id: String, profile: String) =
            SessionSnapshot(id, id, profile, false, 1, 1, 0u, emptyList(), emptyList(), emptySessionInfo)
    }
}
