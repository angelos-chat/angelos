package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotAvatarPick
import tech.route.angelos.android.core.BotCapabilityKind
import tech.route.angelos.android.core.BotCapabilityPicks
import tech.route.angelos.android.core.BotChatOpen
import tech.route.angelos.android.core.BotMeta
import tech.route.angelos.android.core.BotMetaPatch
import tech.route.angelos.android.core.BotMetaSaveOutcome
import tech.route.angelos.android.core.BotRoster
import tech.route.angelos.android.core.BotSession
import tech.route.angelos.android.core.CapabilityPick
import tech.route.angelos.android.core.CompletionItem
import tech.route.angelos.android.core.CompletionResult
import tech.route.angelos.android.core.CompressOutcome
import tech.route.angelos.android.core.CreateSessionOptions
import tech.route.angelos.android.core.FsTextFile
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.McpCatalogEntry
import tech.route.angelos.android.core.McpServer
import tech.route.angelos.android.core.McpServerDraft
import tech.route.angelos.android.core.McpTestOutcome
import tech.route.angelos.android.core.McpTool
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileAsset
import tech.route.angelos.android.core.ProfileConfigureOutcome
import tech.route.angelos.android.core.ProfileConfigureRequest
import tech.route.angelos.android.core.ProfileCreateOutcome
import tech.route.angelos.android.core.ProfileCreateRequest
import tech.route.angelos.android.core.ProfileDeleteOutcome
import tech.route.angelos.android.core.ProfileDetails
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.PromptAttachment
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.RoutineAction
import tech.route.angelos.android.core.RoutineJob
import tech.route.angelos.android.core.RoutineList
import tech.route.angelos.android.core.SessionEvent
import tech.route.angelos.android.core.SessionSnapshot
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SkillHubHit
import tech.route.angelos.android.core.SubmitReceipt
import tech.route.angelos.android.core.SudoPrompt
import tech.route.angelos.android.core.TranscriptMessage
import java.util.Base64
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM port of `Batch5Tests.swift` and the bot-relevant subset of `Batch6Tests.swift`
 * (`Batch6ResidualTests` + `CapabilitiesTests`'s `// MARK: - Bots` cases).
 */
class Batch5BotsTests {
    @get:Rule
    val directory = TemporaryFolder()

    // MARK: - Roster, `@bot` completion & middleware (`Batch5Tests.swift:70-141`)

    @Test
    fun testTheRosterIsTheUnionOfEveryGatewayAndCompletionOffersPlainTags() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("cos", title = "CoS Bot")))
        connect(model, gateway, "g2", listOf(profile("default"), botProfile("cos2", title = "CoS Bot"), botProfile("writer")))

        assertEquals(
            setOf("g1::default", "g1::cos", "g2::default", "g2::cos2", "g2::writer"),
            model.chat.botRoster.map { it.id }.toSet(),
        )

        val live = ProfileScope(gatewayId = "g1", profile = "default")
        val items = BotRules.mentionCompletions(query = "", roster = model.chat.botRoster, live = live)
        assertEquals(
            "the composer's own bot is not offered; its gateway's come first",
            listOf("@cos-bot", "@hermes", "@writer"),
            items.map { it.insert },
        )
        assertFalse("no app gateway id in an inserted tag", items.any { it.insert.contains("@g") })
        val remoteDefault = requireNotNull(items.firstOrNull { it.insert == "@hermes" })
        assertEquals("another gateway's untitled default reads as that gateway", "Bot · Hermes · G2", remoteDefault.meta)
        assertEquals("a remote row claims nothing", emptyList<String>(), remoteDefault.handles)
        assertEquals("the local CoS Bot wins the shared tag", "Bot · CoS Bot · G1", items.firstOrNull { it.insert == "@cos-bot" }?.meta)
        assertEquals(listOf("@cos"), items.firstOrNull { it.insert == "@cos-bot" }?.handles)
        assertEquals(listOf("@writer"), BotRules.mentionCompletions(query = "wri", roster = model.chat.botRoster, live = live).map { it.insert })
        assertEquals("the display name's prefix matches too", 1, BotRules.mentionCompletions(query = "cos b", roster = model.chat.botRoster, live = live).size)
        assertEquals("a prefix, not a substring", 0, BotRules.mentionCompletions(query = "bot", roster = model.chat.botRoster, live = live).size)

        // The composer's `@` merges them ahead of the gateway's own rows.
        model.chat.newSession("g1", profile = "default", select = true).join()
        val session = requireNotNull(model.chat.selected.value)
        val merged = model.chat.completions("ask @wri", session)
        assertEquals(listOf("writer "), merged.map { it.text })
        assertEquals("ask @writer ", CompletionTrigger.apply("writer ", to = "ask @wri", trigger = CompletionTrigger.Path("wri")))
    }

    @Test
    fun testTheMiddlewareNoteIsBuiltExactlyAsDesktopBuildsIt() = withModel(gatewayIds = listOf("g1", "g2")) { gateway, model ->
        connect(
            model,
            gateway,
            "g1",
            listOf(
                profile("default"),
                botProfile("scout", title = "Scout"),
                botProfile("cos", title = "CoS Bot"),
            ),
        )
        connect(
            model,
            gateway,
            "g2",
            listOf(
                profile("default"),
                botProfile("cos2", title = "CoS Bot"),
                botProfile("writer", previous = listOf("scribe")),
            ),
        )
        val live = ProfileScope(gatewayId = "g1", profile = "default")
        val roster = model.chat.botRoster

        val text = "ask @scout and @writer about it"
        val out = requireNotNull(BotRules.middleware(text, roster = roster, live = live, onCanonicalChat = false))
        assertFalse(out.compacted)
        assertEquals(
            text + "\n\n[@mentions resolved from the Bot Mode roster — the user is referring to: " +
                "@scout = agent profile \"scout\" (\"Scout\")" +
                ". If they want one of these agents contacted, compose your own message and send it with your message_agent tool " +
                "(agents on other connected machines are reachable too — the Desktop relays it); never forward the user\u2019s text verbatim. " +
                "If this session has no message_agent tool, agent messaging is unavailable here — say so.]",
            out.text,
        )

        assertNull(BotRules.middleware("mail user@example.com or @nobody", roster = roster, live = live, onCanonicalChat = false))
        assertNull("code is not prose", BotRules.middleware("run `@scout` and\n```\n@scout\n```", roster = roster, live = live, onCanonicalChat = false))
        assertNull("another gateway's bot is not named", BotRules.middleware("ask @writer", roster = roster, live = live, onCanonicalChat = false))
        assertTrue(
            "the remote twin does not make the local tag ambiguous",
            BotRules.middleware("hey @cos-bot", roster = roster, live = live, onCanonicalChat = false)?.text
                ?.contains("@cos = agent profile \"cos\" (\"CoS Bot\")") == true,
        )
        assertNull(BotRules.middleware("hey @cos-bot", roster = roster, live = ProfileScope(gatewayId = "g3", profile = "default"), onCanonicalChat = false))
        assertEquals(listOf("g2::cos2"), BotRules.resolveMentions("hey @cos-bot@g2", roster = roster, live = live).map { it.id })
        assertEquals("once each, any case", listOf("g1::scout"), BotRules.resolveMentions("hey @Research @SCOUT @scout", roster = roster, live = live).map { it.id })
        assertEquals("a previous name fills a gap", listOf("g2::writer"), BotRules.resolveMentions("ping @scribe", roster = roster, live = live).map { it.id })
        assertEquals("the composer's own bot never resolves", listOf("g2::default"), BotRules.resolveMentions("@hermes hi", roster = roster, live = live).map { it.id })
    }

    @Test
    fun testAComposerSendCarriesTheNoteAndTheBubbleShowsWhatWasSent() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout")))
        model.chat.newSession("g1", profile = "default", select = true).join()
        val session = requireNotNull(model.chat.selected.value)

        model.chat.submit("tell @scout hi", session)
        val sent = requireNotNull(gateway.submitted.firstOrNull()?.second)
        assertTrue(
            sent,
            sent.contains("tell @scout hi\n\n[@mentions resolved from the Bot Mode roster") &&
                sent.contains("@scout = agent profile \"scout\""),
        )
        assertTrue(userTexts(session).firstOrNull()?.startsWith("tell @scout hi\n\n[@mentions resolved") == true)
    }

    // MARK: - Bot Chat (`Batch5Tests.swift:145-196`)

    @Test
    fun testABotRowOpensItsOneChatWithoutAKickoffAndJoinsADoubleClick() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-old")))
        val scout = bot(model, "g1", "scout")
        val first = async { model.chat.openBotChat(scout) }
        val second = async { model.chat.openBotChat(scout) }
        first.await()
        second.await()

        assertEquals("one flight for a double click", listOf("openBotChat g1 scout pointer=chat-old create=true"), gateway.calls("openBotChat"))
        val ref = SessionRef(gatewayId = "g1", sessionId = "botchat-scout")
        assertEquals(ref, model.chat.selected.value?.ref)
        assertEquals("Bot Chat", model.chat.titleFor(ref, fallback = null))
        assertEquals("g1::scout", model.chat.rail.railPreferences.value.selectedBot)
        assertTrue("a row click never sends the intro", gateway.calls("submitPrompt").isEmpty())
        assertEquals("g1::scout", model.chat.botForChat(ref)?.id)

        // Already open: shown and re-read, nothing made.
        gateway.botChats["g1/scout"] = "botchat-scout"
        model.chat.newSession("g1", select = true).join()
        model.chat.openBotChat(scout)
        assertEquals(ref, model.chat.selected.value?.ref)
        assertEquals("resumeSession g1 botchat-scout", gateway.calls("resumeSession").last())
    }

    @Test
    fun testAnUntitledNewChatSendsTheCompatKickoff() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout")))
        gateway.botChatUntitled = true
        model.chat.openBotChat(bot(model, "g1", "scout"))
        assertEquals(listOf("submitPrompt botchat-scout Hey, tell me about yourself!"), gateway.calls("submitPrompt"))
    }

    @Test
    fun testNewInABotChatCompactsInsteadOfForking() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        gateway.botChats["g1/scout"] = "chat-1"
        model.chat.openBotChat(bot(model, "g1", "scout"))
        val ref = SessionRef(gatewayId = "g1", sessionId = "chat-1")
        eventually { model.chat.sessions.value[ref]?.state?.historyLoaded == true }
        val session = model.chat.sessions.value.getValue(ref)

        model.chat.submit("/new", session)
        assertEquals(listOf("compressSession chat-1 focus=-"), gateway.calls("compressSession"))
        assertEquals("desktop's toast", BotRules.neverResetsNotice, model.chat.lastNotice.value)
        assertEquals("no new session", 1, model.chat.sessions.value.size)

        model.chat.newSession("g1", profile = "default", select = true).join()
        val normalSession = requireNotNull(model.chat.selected.value)
        model.chat.submit("/new", normalSession)
        assertEquals("a Sessions chat keeps /new", 1, gateway.calls("compressSession").size)
    }

    // MARK: - A bot's chat opens from the device's copy (§3o.B)

    @Test
    fun aKnownBotChatOpensFromTheDeviceCopyBeforeTheGatewayAnswers() = withModel(cache = InMemoryChatCacheStore()) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        gateway.botChats["g1/scout"] = "chat-1"
        val ref = SessionRef("g1", "chat-1")
        saveCopy(model, ref, "scout", "Saved hello")
        gateway.botOpenGate = CompletableDeferred()
        gateway.resumeGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "g1", "scout"))
        eventually { model.chat.selected.value?.transcript?.value?.cached == true }
        val session = requireNotNull(model.chat.selected.value)
        assertEquals(ref, session.ref)
        val copy = session.transcript.value
        assertEquals("the copy, under the indicator", HistoryView.LoadingNew, copy.historyView)
        assertFalse(copy.historyReady)
        assertEquals(listOf("Saved hello"), userTexts(session))
        assertEquals(listOf("openBotChat g1 scout pointer=chat-1 create=true"), gateway.calls("openBotChat"))
        assertTrue("nothing is read before the gateway names the chat", gateway.calls("resumeSession").isEmpty())
        model.chat.editDraft(session, "Ship it").join()
        model.chat.send(session).join()
        assertTrue("sending waits for the live history", gateway.calls("submitPrompt").isEmpty())

        // The gateway names the same chat: its history is read under the same indicator.
        gateway.botOpenGate!!.complete(Unit)
        eventually { gateway.calls("resumeSession").isNotEmpty() }
        assertEquals(HistoryView.LoadingNew, session.transcript.value.historyView)
        assertEquals(listOf("Saved hello"), userTexts(session))
        model.chat.send(session).join()
        assertTrue(gateway.calls("submitPrompt").isEmpty())

        gateway.resumeGate!!.complete(Unit)
        opening.join()
        val live = session.transcript.value
        assertEquals(HistoryView.Live, live.historyView)
        assertTrue(live.historyReady)
        assertEquals(listOf("History"), userTexts(session))
        assertSame(session, model.chat.selected.value)
        assertEquals(listOf("resumeSession g1 chat-1"), gateway.calls("resumeSession"))
        model.chat.send(session).join()
        assertEquals(listOf("submitPrompt chat-1 Ship it"), gateway.calls("submitPrompt"))
    }

    @Test
    fun aKnownBotChatWithNoCopyShowsTheSkeleton() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        gateway.botChats["g1/scout"] = "chat-1"
        gateway.botOpenGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "g1", "scout"))
        eventually { model.chat.selected.value?.ref == SessionRef("g1", "chat-1") }
        val session = requireNotNull(model.chat.selected.value)
        assertEquals(HistoryView.Skeleton, session.transcript.value.historyView)
        gateway.botOpenGate!!.complete(Unit)
        opening.join()
        assertEquals(HistoryView.Live, session.transcript.value.historyView)
        assertEquals(listOf("History"), userTexts(session))
    }

    @Test
    fun aFailedBotOpenKeepsTheCopyWithTheFailureAndRetryLoadsIt() = withModel(cache = InMemoryChatCacheStore()) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        gateway.botChats["g1/scout"] = "chat-1"
        val ref = SessionRef("g1", "chat-1")
        saveCopy(model, ref, "scout", "Saved hello")
        gateway.failBotOpen = true
        model.chat.openBotChat(bot(model, "g1", "scout"))
        val session = requireNotNull(model.chat.selected.value)
        assertEquals(ref, session.ref)
        eventually { userTexts(session) == listOf("Saved hello") }
        val failed = session.transcript.value
        assertEquals("the copy stays, with the failure", HistoryView.LoadNewFailed, failed.historyView)
        assertTrue(failed.loadError.orEmpty().contains("Open failed"))
        assertFalse(failed.historyReady)
        assertNull("said in the chat, not in a toast", model.chat.lastError.value)

        gateway.failBotOpen = false
        model.chat.retry(session).join()
        assertEquals("Retry opens the bot again", 2, gateway.calls("openBotChat").size)
        assertEquals(HistoryView.Live, session.transcript.value.historyView)
        assertEquals(listOf("History"), userTexts(session))
        assertSame(session, model.chat.selected.value)
    }

    @Test
    fun aCopyOfAnOlderChatGivesWayToTheChatTheGatewayNames() = withModel(cache = InMemoryChatCacheStore()) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-old")))
        gateway.botChats["g1/scout"] = "chat-new"
        val old = SessionRef("g1", "chat-old")
        saveCopy(model, old, "scout", "Saved hello")
        gateway.botOpenGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "g1", "scout"))
        eventually { model.chat.selected.value?.transcript?.value?.cached == true }
        assertEquals(old, model.chat.selected.value?.ref)
        gateway.botOpenGate!!.complete(Unit)
        opening.join()
        val session = requireNotNull(model.chat.selected.value)
        assertEquals(SessionRef("g1", "chat-new"), session.ref)
        assertNull("the untouched copy of the older chat goes", model.chat.sessions.value[old])
        assertEquals(listOf("resumeSession g1 chat-new"), gateway.calls("resumeSession"))
        assertEquals(HistoryView.Live, session.transcript.value.historyView)
    }

    @Test
    fun aBotWithNoKnownChatShowsThePlaceholderThenTheChatTheGatewayNamesAndItsIntro() = withModel(cache = InMemoryChatCacheStore()) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout")))
        model.chat.newSession("g1", profile = "default", select = true).join()
        val before = model.chat.selected.value
        gateway.botChatUntitled = true
        gateway.botOpenGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "g1", "scout"))
        eventually { gateway.calls("openBotChat").isNotEmpty() }
        // §3o.B round 2: switched at once, to the skeleton under the bot, before the gateway answers.
        val placeholder = requireNotNull(model.chat.selected.value)
        assertTrue(placeholder !== before)
        assertTrue(placeholder.isBotPlaceholder)
        assertEquals("scout", placeholder.profile)
        assertEquals(HistoryView.Skeleton, placeholder.transcript.value.historyView)
        assertFalse(placeholder.transcript.value.historyReady)
        assertTrue("never listed", model.chat.sessions.value.keys.none { it.sessionId.isEmpty() })
        model.chat.editDraft(placeholder, "Hi there").join()
        model.chat.send(placeholder).join()
        assertTrue("the placeholder is never sendable", gateway.calls("submitPrompt").isEmpty())
        gateway.botOpenGate!!.complete(Unit)
        opening.join()
        val session = requireNotNull(model.chat.selected.value)
        assertEquals("botchat-scout", session.ref.sessionId)
        assertTrue("nothing is left behind", model.chat.sessions.value.keys.none { it.sessionId.isEmpty() })
        assertEquals("what was typed moves to the chat", "Hi there", session.draft.value)
        assertEquals("the intro rules are as before", listOf("submitPrompt botchat-scout Hey, tell me about yourself!"), gateway.calls("submitPrompt"))
    }

    @Test
    fun aFailedOpenOfABotWithNoKnownChatStaysWithTheFailureAndRetryOpensIt() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout")))
        gateway.failBotOpen = true
        model.chat.openBotChat(bot(model, "g1", "scout"))
        val placeholder = requireNotNull(model.chat.selected.value)
        assertTrue(placeholder.isBotPlaceholder)
        val failed = placeholder.transcript.value
        assertEquals("the failure, in the chat", HistoryView.Failed, failed.historyView)
        assertTrue(failed.loadError.orEmpty().contains("Open failed"))
        assertNull("said in the chat, not in a toast", model.chat.lastError.value)
        assertTrue(model.chat.sessions.value.keys.none { it.sessionId.isEmpty() })

        gateway.failBotOpen = false
        model.chat.retry(placeholder).join()
        eventually { model.chat.selected.value?.ref?.sessionId == "botchat-scout" }
        assertEquals("Retry opens the bot again", 2, gateway.calls("openBotChat").size)
        assertTrue(model.chat.sessions.value.keys.none { it.sessionId.isEmpty() })
    }

    @Test
    fun aPlaceholderLeftBeforeTheAnswerLeavesNothingBehind() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout")))
        gateway.botOpenGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "g1", "scout"))
        eventually { model.chat.selected.value?.isBotPlaceholder == true }
        model.chat.showRecent().join()
        gateway.botOpenGate!!.complete(Unit)
        opening.join()
        assertNull("the answer does not pull the user back", model.chat.selected.value)
        assertTrue(model.chat.sessions.value.keys.none { it.sessionId.isEmpty() })
    }

    @Test
    fun aBotChatAlreadyOpenIsShownAtOnceUnderTheIndicatorUntilConfirmed() = withModel(cache = InMemoryChatCacheStore()) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        gateway.botChats["g1/scout"] = "chat-1"
        val ref = SessionRef("g1", "chat-1")
        model.chat.openSession("g1", "chat-1", "scout").join()
        eventually { model.chat.sessions.value[ref]?.transcript?.value?.historyView == HistoryView.Live }
        val open = requireNotNull(model.chat.sessions.value[ref])
        model.chat.newSession("g1", profile = "default", select = true).join()
        assertTrue(model.chat.selected.value !== open)
        gateway.botOpenGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "g1", "scout"))
        eventually { model.chat.selected.value === open }
        assertEquals("its rows, under the indicator", HistoryView.LoadingNew, open.transcript.value.historyView)
        assertFalse(open.transcript.value.historyReady)
        assertEquals(listOf("History"), userTexts(open))
        gateway.botOpenGate!!.complete(Unit)
        opening.join()
        eventually { open.transcript.value.historyView == HistoryView.Live }
        assertSame(open, model.chat.selected.value)
        assertEquals(1, model.chat.sessions.value.keys.count { it.sessionId == "chat-1" })
    }

    @Test
    fun anUnreachableBotShowsItsChatWithTheFailureAndRetryOpensIt() = withModel(cache = InMemoryChatCacheStore()) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        gateway.botChats["g1/scout"] = "chat-1"
        val ref = SessionRef("g1", "chat-1")
        saveCopy(model, ref, "scout", "Saved hello")
        model.chat.openBotChat(bot(model, "g1", "scout").copy(reachable = false))
        val session = requireNotNull(model.chat.selected.value)
        assertEquals("switched to the bot's chat all the same", ref, session.ref)
        eventually { userTexts(session) == listOf("Saved hello") }
        val failed = session.transcript.value
        assertEquals("the copy, with the failure", HistoryView.LoadNewFailed, failed.historyView)
        assertTrue(failed.loadError.orEmpty().contains("couldn’t reach"))
        assertFalse(failed.historyReady)
        assertNull("said in the chat, not in a toast", model.chat.lastError.value)
        assertTrue("nothing was asked of the gateway", gateway.calls("openBotChat").isEmpty())

        model.chat.retry(session).join()
        assertEquals("Retry opens the bot", 1, gateway.calls("openBotChat").size)
        eventually { session.transcript.value.historyView == HistoryView.Live }
        assertEquals(listOf("History"), userTexts(session))
        assertSame(session, model.chat.selected.value)
    }

    @Test
    fun anUnreachableBotWithNoCopyOrKnownChatShowsTheFailureOverNothing() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout"), botProfile("atlas", canonical = "chat-a")))
        model.chat.openBotChat(bot(model, "g1", "atlas").copy(reachable = false))
        val known = requireNotNull(model.chat.selected.value)
        assertEquals(SessionRef("g1", "chat-a"), known.ref)
        assertEquals("no copy: the failure card", HistoryView.Failed, known.transcript.value.historyView)

        model.chat.openBotChat(bot(model, "g1", "scout").copy(reachable = false))
        val placeholder = requireNotNull(model.chat.selected.value)
        assertTrue(placeholder.isBotPlaceholder)
        assertEquals(HistoryView.Failed, placeholder.transcript.value.historyView)
        assertTrue(placeholder.transcript.value.loadError.orEmpty().contains("couldn’t reach"))
        model.chat.retry(placeholder).join()
        eventually { model.chat.selected.value?.ref?.sessionId == "botchat-scout" }
        assertTrue(model.chat.sessions.value.keys.none { it.sessionId.isEmpty() })
    }

    @Test
    fun aBotOnADisconnectedGatewayShowsItsCopyWithTheFailure() = withModel(cache = InMemoryChatCacheStore()) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        val ref = SessionRef("g1", "chat-1")
        saveCopy(model, ref, "scout", "Saved hello")
        val scout = bot(model, "g1", "scout")
        model.disconnect("g1")
        eventually { model.stateFor("g1") == ConnectionState.Disconnected }
        model.chat.openBotChat(scout)
        val session = requireNotNull(model.chat.selected.value)
        assertEquals(ref, session.ref)
        eventually { userTexts(session) == listOf("Saved hello") }
        assertEquals(HistoryView.LoadNewFailed, session.transcript.value.historyView)
        assertNull(model.chat.lastError.value)
    }

    @Test
    fun aBotChatHeldUnderAnotherProfileIsNotShownAsTheBotsAndTheChatSaysWhy() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        gateway.botChats["g1/scout"] = "chat-1"
        val ref = SessionRef("g1", "chat-1")
        model.chat.openSession("g1", "chat-1", "default").join()
        val held = requireNotNull(model.chat.sessions.value[ref])
        model.chat.newSession("g1", profile = "default", select = true).join()
        gateway.botOpenGate = CompletableDeferred()
        val opening = model.chat.launchOpenBotChat(bot(model, "g1", "scout"))
        eventually { model.chat.selected.value?.isBotPlaceholder == true }
        val placeholder = requireNotNull(model.chat.selected.value)
        assertEquals("the profile guard: not the held chat's rows", HistoryView.Skeleton, placeholder.transcript.value.historyView)
        gateway.botOpenGate!!.complete(Unit)
        opening.join()
        assertSame(placeholder, model.chat.selected.value)
        assertEquals(HistoryView.Failed, placeholder.transcript.value.historyView)
        assertTrue(placeholder.transcript.value.loadError.orEmpty().contains("different profile"))
        assertSame("the held chat is left as it was", held, model.chat.sessions.value[ref])
        assertEquals("default", held.profile)
    }

    // MARK: - Create, edit, look, pin, hide, duplicate, delete (`Batch5Tests.swift:198-322`)

    @Test
    fun testCreatingABotWritesItsLookAndKicksOffItsChat() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        val form = BotForm(
            gatewayId = "g1",
            name = "Research Buddy",
            shape = "capsule",
            description = "Reads papers",
            color = "#9b7bff",
        )
        val result = model.chat.createBot(form)
        assertEquals(BotSaveResult.Done, result)
        val request = requireNotNull(gateway.createRequests.firstOrNull())
        assertEquals("research-buddy", request.name)
        assertEquals(
            "# Research Buddy\n\n**Mission:** Reads papers\n\nYou are Research Buddy, a persistent named agent (profile `research-buddy`) on this machine.\nYou keep your own memory, skills, and conversation history across sessions.",
            request.soul,
        )
        val (owner, look) = requireNotNull(gateway.metaPatches.firstOrNull())
        assertEquals("g1/research-buddy", owner)
        assertEquals(true, look.custom)
        assertEquals("Research Buddy", look.title)
        assertEquals(listOf("capsule", "#9b7bff", "shape"), listOf(look.shape, look.color, look.imageKind))
        assertNotNull(look.created)
        assertEquals(listOf("submitPrompt botchat-research-buddy Hey, tell me about yourself!"), gateway.calls("submitPrompt"))
        assertEquals("g1::research-buddy", model.chat.rail.railPreferences.value.selectedBot)

        gateway.runtimeProblems["g1/quiet"] = "No LLM provider"
        model.chat.createBot(BotForm(gatewayId = "g1", name = "quiet"))
        assertEquals("no intro for a bot that cannot run yet", 1, gateway.calls("submitPrompt").size)
        assertTrue(model.chat.lastNotice.value?.contains("skipped its introduction") == true)
        val taken = model.chat.createBot(BotForm(gatewayId = "g1", name = "Quiet"))
        assertEquals(BotSaveResult.Failed("An agent named “quiet” already exists."), taken)
    }

    @Test
    fun testEditingABotSavesItsLookAndConfiguresTheRestAskingForAGuardedModel() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", title = "Scout")))
        gateway.guardedProfileModels = setOf("opus-max")
        val scout = bot(model, "g1", "scout")
        val original = BotForm(gatewayId = "g1", name = "scout", shape = "cloud", description = "old", soul = "# Scout", model = "base", provider = "acme")
        val edited = original.copy(shape = "droplet", description = "new", model = "opus-max")

        val first = model.chat.saveBot(scout, form = edited, original = original)
        assertEquals(BotSaveResult.ConfirmModel("opus-max is expensive."), first)
        val confirmed = model.chat.saveBot(scout, form = edited, original = original, confirmModel = true)
        assertEquals(BotSaveResult.Done, confirmed)
        val last = requireNotNull(gateway.configureRequests.lastOrNull()?.second)
        assertEquals(listOf("new", "opus-max", "acme", null), listOf(last.description, last.model, last.provider, last.soul))
        assertTrue(last.confirmExpensiveModel)
        assertEquals("droplet", gateway.metaPatches.lastOrNull()?.second?.shape)
        assertEquals("an untouched colour is not rewritten", null, gateway.metaPatches.lastOrNull()?.second?.color)
        assertEquals(true, gateway.metaPatches.lastOrNull()?.second?.custom)
        assertFalse(gateway.callLog.any { it.contains("cli.exec") })
    }

    @Test
    fun testAutoRemovesTheShapeAndANonAsciiNameIsKeptAsTheTitle() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", title = "Scout")))
        val scout = bot(model, "g1", "scout")
        val original = BotForm(gatewayId = "g1", name = "scout", shape = "cloud", color = "#9b7bff")
        assertEquals(BotSaveResult.Done, model.chat.saveBot(scout, form = original.copy(shape = null), original = original))
        val auto = requireNotNull(gateway.metaPatches.lastOrNull()?.second)
        assertEquals("Auto clears the stored shape", "", auto.shape)
        assertEquals("the colour was not touched", null, auto.color)
        assertEquals("the colour is still an explicit pick", true, auto.custom)
        assertEquals(BotSaveResult.Done, model.chat.saveBot(scout, form = BotForm(gatewayId = "g1", name = "scout"),
            original = original))
        assertEquals("no explicit pick left: custom is not forced", null, gateway.metaPatches.lastOrNull()?.second?.custom)

        assertEquals(BotSaveResult.Done, model.chat.createBot(BotForm(gatewayId = "g1", name = "Café Noir")))
        val look = requireNotNull(gateway.metaPatches.lastOrNull()?.second)
        assertEquals("Café Noir", look.title)
        assertEquals(null, look.custom)
        assertEquals(null, look.shape)
    }

    @Test
    fun testCreatePreservesTypedDisplayNameAndSurfacesStylingFailure() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        val res = model.chat.createBot(
            BotForm(
                gatewayId = "g1",
                name = "Marketing",
                shape = "cloud",
                color = "#9b7bff",
            ),
        )
        assertEquals(BotSaveResult.Done, res)
        assertEquals("marketing", gateway.createRequests.last().name)
        val look = requireNotNull(gateway.metaPatches.lastOrNull()?.second)
        assertEquals("Marketing", look.title)
        assertEquals("cloud", look.shape)
        assertEquals("#9b7bff", look.color)
        assertEquals(true, look.custom)

        gateway.metaOutcome = BotMetaSaveOutcome.Failed
        val res2 = model.chat.createBot(
            BotForm(
                gatewayId = "g1",
                name = "iOS Helper",
                shape = "droplet",
                color = "#66d1ff",
            ),
        )
        assertEquals(BotSaveResult.Done, res2)
        assertTrue(
            "notice should warn when styling could not be saved: ${model.chat.lastNotice.value}",
            model.chat.lastNotice.value?.contains("appearance") == true ||
                model.chat.lastNotice.value?.contains("look") == true,
        )
    }

    @Test
    fun testEditCanUpdateDisplayNameAndStylingTogether() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("marketing")))
        val marketing = bot(model, "g1", "marketing")
        val original = BotForm(gatewayId = "g1", name = "Marketing", shape = null, color = null)
        val edited = original.copy(name = "Growth Marketing", shape = "pebble", color = "#34d399")
        assertEquals(BotSaveResult.Done, model.chat.saveBot(marketing, form = edited, original = original))
        val patch = requireNotNull(gateway.metaPatches.lastOrNull()?.second)
        assertEquals("Growth Marketing", patch.title)
        assertEquals("pebble", patch.shape)
        assertEquals("#34d399", patch.color)
        assertEquals(true, patch.custom)
    }

    @Test
    fun testPinnedAndHiddenBotsAreOrderedAndWrittenThroughUiMeta() = withModel { gateway, model ->
        connect(
            model,
            gateway,
            "g1",
            listOf(
                botProfile("default", lastActive = 100.0, canonical = "chat-default"),
                botProfile("busy", lastActive = 900.0, canonical = "chat-busy"),
                botProfile("quiet", lastActive = 50.0, canonical = "chat-quiet"),
            ),
        )
        assertEquals(listOf("busy", "default", "quiet"), model.chat.botSections().visible.flatMap { it.bots }.map { it.name })
        model.chat.setBotPinned(bot(model, "g1", "quiet"), true)
        assertEquals(listOf("quiet", "busy", "default"), model.chat.botSections().visible.flatMap { it.bots }.map { it.name })
        model.chat.setBotHidden(bot(model, "g1", "busy"), true)
        assertEquals(listOf("quiet", "default"), model.chat.botSections().visible.flatMap { it.bots }.map { it.name })
        assertEquals(listOf("busy"), model.chat.botSections().hidden.map { it.name })
        assertEquals(listOf("g1/quiet", "g1/busy"), gateway.metaPatches.map { it.first })
        assertEquals(listOf(true, true), listOf(gateway.metaPatches[0].second.pinned, gateway.metaPatches[1].second.hidden))

        // A write the gateway did not take is put back.
        gateway.metaOutcome = BotMetaSaveOutcome.Failed
        model.chat.setBotPinned(bot(model, "g1", "default"), true)
        assertFalse(bot(model, "g1", "default").isPinned)
        assertNotNull(model.chat.lastError.value)
    }

    @Test
    fun testTwoGatewaysGetOneSectionEach() = withModel(gatewayIds = listOf("g1", "g2")) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default")))
        connect(model, gateway, "g2", listOf(profile("default"), botProfile("scout")))
        // One section per gateway is "All gateways"; by default only the active one shows.
        model.chat.setShowAllGateways(true).join()
        val sections = model.chat.botSections().visible
        assertEquals(listOf("G1", "G2"), sections.map { it.title })
        assertEquals(listOf("default", "scout"), sections[1].bots.map { it.name }.sorted())
    }

    @Test
    fun testBotsAreScopedToTheActiveGatewayUnlessAllGatewaysIsChosen() = withModel(gatewayIds = listOf("g1", "g2")) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default")))
        connect(model, gateway, "g2", listOf(profile("default"), botProfile("scout")))
        fun shown() = model.chat.botSections().visible.flatMap { it.bots }.map { it.gatewayId to it.name }.sortedBy { it.first + it.second }
        model.selectGateway("g2")
        eventually { model.activeGateway.value?.id == "g2" }
        assertEquals(listOf("g2" to "default", "g2" to "scout"), shown())

        model.chat.setShowAllGateways(true).join()
        assertEquals(listOf("g1" to "default", "g2" to "default", "g2" to "scout"), shown())

        // Choosing a gateway scopes the list again, to the one chosen.
        model.selectGateway("g1")
        eventually { model.activeGateway.value?.id == "g1" }
        assertFalse(model.chat.showAllGateways)
        assertEquals(listOf("g1" to "default"), shown())
    }

    @Test
    fun testDuplicatingABotClonesItsProfileAndLook() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", title = "Scout"), botProfile("scout-2")))
        model.chat.duplicateBot(bot(model, "g1", "scout"))
        assertEquals(listOf("createProfile g1 scout-3 clone=scout"), gateway.calls("createProfile"))
        assertEquals("the description its backend holds now", "about scout", gateway.createRequests.firstOrNull()?.description)
        assertEquals("g1/scout-3", gateway.metaPatches.lastOrNull()?.first)
        assertEquals("Scout (copy)", gateway.metaPatches.lastOrNull()?.second?.title)
    }

    @Test
    fun testDeletingABotAsksFirstThenClosesItsChat() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout")))
        val scout = bot(model, "g1", "scout")
        model.chat.openBotChat(scout)
        model.chat.requestDeleteBot(scout)
        assertTrue("nothing before the yes", gateway.calls("deleteProfile").isEmpty())
        val confirmation = requireNotNull(model.chat.pendingConfirmation.value)
        assertEquals("Delete the bot “Scout”?", confirmation.heading)
        model.chat.confirm(confirmation)
        assertEquals(listOf("deleteProfile g1 scout"), gateway.calls("deleteProfile"))
        assertTrue(model.chat.sessions.value.values.none { it.profile == "scout" })
        assertEquals("g1::default", model.chat.rail.railPreferences.value.selectedBot)
        assertNull(model.chat.bot("g1::scout"))
    }

    @Test
    fun testNewActivityMarksOtherBotsUnreadAfterTheFirstRead() = withModel { gateway, model ->
        connect(
            model,
            gateway,
            "g1",
            listOf(
                profile("default"),
                botProfile("a", lastActive = 10.0, canonical = "chat-a"),
                botProfile("b", lastActive = 10.0, canonical = "chat-b"),
            ),
        )
        assertTrue("old history is never unread", model.chat.bots.value.unread.isEmpty())
        model.chat.selectBot(bot(model, "g1", "a"))
        gateway.botRosters["g1"] = BotRoster(
            profiles = listOf(
                profile("default"),
                botProfile("a", lastActive = 20.0, canonical = "chat-a"),
                botProfile("b", lastActive = 20.0, canonical = "chat-b"),
            ),
            botModeProtocol = true,
        )
        model.chat.refreshBotRoster("g1")
        assertEquals(setOf("g1::b"), model.chat.bots.value.unread)
        model.chat.selectBot(bot(model, "g1", "b"))
        assertTrue(model.chat.bots.value.unread.isEmpty())
    }

    // MARK: - Mode, Routines, palette (`Batch5Tests.swift:323-374`)

    @Test
    fun testTheModeAndSelectedBotPersistAndRoutinesShowOnlyInBotsMode() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout")))
        assertFalse(model.chat.rail.railPanes.contains(RailPane.Routines))
        model.chat.setSidebarMode(SidebarMode.Bots)
        assertTrue(model.chat.rail.railPanes.contains(RailPane.Routines))
        model.chat.selectBot(bot(model, "g1", "scout"))
        model.chat.rail.showRail(RailPane.Routines).join()
        assertEquals(RailPane.Routines, model.chat.rail.railPane)
        assertEquals(
            WorkspacePreferences(inspectorVisible = true, railPane = RailPane.Routines, sidebarMode = SidebarMode.Bots, selectedBot = "g1::scout"),
            model.chat.rail.railPreferences.value,
        )
        model.chat.setSidebarMode(SidebarMode.Sessions)
        assertEquals(RailPane.Details, model.chat.rail.railPane)
        assertFalse(model.chat.rail.railPanes.contains(RailPane.Routines))
    }

    @Test
    fun testRoutinesLoadForTheBotAndDeleteAsksFirst() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout")))
        gateway.storedRoutines["g1/scout"] = mutableListOf(
            RoutineJob(
                jobId = "j1",
                name = "Digest",
                schedule = "every day",
                enabled = true,
                state = "scheduled",
                nextRunAt = null,
                lastRunAt = null,
                lastStatus = null,
                promptPreview = "x",
                deliver = null,
                model = null,
                workdir = null,
                repeat = null,
                pausedReason = null,
                lastFireError = null,
                lastDeliveryError = null,
            ),
        )
        model.chat.setSidebarMode(SidebarMode.Bots)
        val scout = bot(model, "g1", "scout")
        model.chat.selectBot(scout)
        assertEquals("g1::scout", model.chat.routinesOwner?.id)
        model.chat.rail.loadRailPane(RailPane.Routines)
        assertEquals(listOf("j1"), model.chat.bots.value.routines["g1::scout"]?.value?.map { it.jobId })
        model.chat.routineAction(scout.scope, jobId = "j1", action = RoutineAction.PAUSE)
        assertEquals(false, model.chat.bots.value.routines["g1::scout"]?.value?.firstOrNull()?.enabled)
        val job = requireNotNull(model.chat.bots.value.routines["g1::scout"]?.value?.firstOrNull())
        model.chat.requestDeleteRoutine(scout, job = job)
        assertTrue("nothing before the yes", gateway.calls("botRoutineAction").none { it.endsWith("remove") })
        model.chat.confirm(requireNotNull(model.chat.pendingConfirmation.value))
        assertEquals("botRoutineAction g1 scout j1 remove", gateway.calls("botRoutineAction").last())
        assertEquals(0, model.chat.bots.value.routines["g1::scout"]?.value?.size)
    }

    @Test
    fun testThePaletteOffersNewBot() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        val item = requireNotNull(model.palette.items().firstOrNull { it.id == "hermes-bots.new-agent" })
        assertEquals("New bot…", item.title)
        model.palette.perform(item.action)
        assertEquals(SidebarMode.Bots, model.chat.sidebarMode)
        assertEquals(BotRules.createFirstHint, model.chat.lastNotice.value)
        assertEquals(AppDestination.Bots, model.palette.navigationRequest.value)
    }

    // MARK: - Look (`Batch5Tests.swift:375-390`)

    @Test
    fun testTheAvatarLookFollowsDesktopsRules() {
        val named = RosterBot(gatewayId = "g", gatewayName = "G", profile = botProfile("scout"))
        assertTrue(tech.route.angelos.android.core.botAvatarShapes().contains(BotRules.appearance(named).shape))
        assertEquals(BotRules.defaultShape("scout"), BotRules.appearance(named).shape)
        val primary = RosterBot(gatewayId = "g", gatewayName = "G", profile = profile("default"))
        assertEquals("the primary uses a circle", "circle", BotRules.appearance(primary).shape)
        assertNull(BotRules.profileHue("default"))
        // `hashString("ab")` = 97 * 31 + 98 = 3105 -> hue 225.
        assertEquals(225, BotRules.profileHue("ab"))
        assertEquals("Research Buddy 2x", BotRules.titleCase("research buddy 2x"))
        assertEquals(listOf("research-buddy", "researchbuddy"), BotRules.mentionNameForms("Research Buddy!"))
        assertEquals("reserved", emptyList<String>(), BotRules.mentionNameForms("Hermes"))
    }

    // MARK: - Secure-input sheet guard (`Batch5Tests.swift:392-417`)

    @Test
    fun testProjectFileAndBotSheetsWaitWhileASecurePromptShows() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        val ref = openSession(model, "g1", "s1")
        gateway.emitSession(
            ref,
            SessionEvent.SudoRequested(
                SudoPrompt(requestId = "srq-1", command = "sudo ls", replayed = false),
            ),
        )
        eventually { model.chat.presentedSecureInput != null }
        val scope = ProfileScope(gatewayId = "g1", profile = "default")
        model.chat.requestProjectEditor(ProjectEditorRequest.Create(scope))
        model.chat.requestProjectFolders(ProjectFoldersRequest(scope = scope, projectId = "p1", name = "P"))
        model.chat.requestRenameProject(scope, projectId = "p1", name = "P")
        model.chat.rail.openFile(SessionTarget(ref = ref, profile = "default", title = "t"), path = "/w/a.txt")
        model.chat.requestBotEditor(BotEditorRequest.Create(gatewayId = "g1"))
        assertNull(model.chat.projectEditor.value)
        assertNull(model.chat.projectFolders.value)
        assertNull(model.chat.renameRequest.value)
        assertNull(model.chat.rail.state.value.openFile)
        assertNull(model.chat.bots.value.editor)
        model.chat.respondSecureInput(requireNotNull(model.chat.presentedSecureInput), value = "")
        model.chat.requestProjectEditor(ProjectEditorRequest.Create(scope))
        assertNotNull("after the prompt is answered the sheet opens", model.chat.projectEditor.value)
    }

    // MARK: - Batch 5 review fixes (`Batch5Tests.swift:419-556`)

    @Test
    fun testAClickWhileANewBotsChatOpensJoinsThatOpen() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        gateway.openBotChatDelayMs = 200L
        val creating = async { model.chat.createBot(BotForm(gatewayId = "g1", name = "scout")) }
        eventually { gateway.calls("openBotChat").size == 1 }
        model.chat.openBotChat(RosterBot(gatewayId = "g1", gatewayName = "G1", profile = botProfile("scout")))
        creating.await()
        assertEquals("the click joined the create's open", 1, gateway.calls("openBotChat").size)
        assertEquals("one intro", listOf("submitPrompt botchat-scout Hey, tell me about yourself!"), gateway.calls("submitPrompt"))
    }

    @Test
    fun testNewInABotChatThatIsNotTheSelectedBotsStillCompacts() = withModel { gateway, model ->
        connect(
            model,
            gateway,
            "g1",
            listOf(
                profile("default"),
                botProfile("scout", canonical = "chat-s"),
                botProfile("writer", canonical = "chat-w"),
            ),
        )
        gateway.botChats["g1/scout"] = "chat-s"
        gateway.botChats["g1/writer"] = "chat-w"
        model.chat.openBotChat(bot(model, "g1", "scout"))
        val scoutSession = requireNotNull(model.chat.selected.value)
        model.chat.openBotChat(bot(model, "g1", "writer"))
        assertEquals("g1::writer", model.chat.rail.railPreferences.value.selectedBot)
        model.chat.submit("/new", scoutSession)
        assertEquals(listOf("compressSession chat-s focus=-"), gateway.calls("compressSession"))
        assertEquals("no new session", 2, model.chat.sessions.value.size)
    }

    @Test
    fun testTheRosterPollIsSharedAndWaitsWhileTheAppIsInactive() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        model.chat.botsPaneShown(true)
        model.chat.botsPaneShown(true)
        assertTrue(model.chat.isPollingBotRosters)
        model.chat.setAppActive(false)
        val before = gateway.calls("botRoster").size
        model.chat.botPollTick()
        assertEquals("nothing read while inactive", before, gateway.calls("botRoster").size)
        model.chat.setAppActive(true)
        eventually { gateway.calls("botRoster").size > before }
        model.chat.botsPaneShown(false)
        assertTrue("another pane is still shown", model.chat.isPollingBotRosters)
        model.chat.botsPaneShown(false)
        assertFalse(model.chat.isPollingBotRosters)
        val after = gateway.calls("botRoster").size
        model.chat.botPollTick()
        assertEquals("no pane shown, nothing read", after, gateway.calls("botRoster").size)
    }

    @Test
    fun testAColdRosterIsReadAtMostOnceForSeveralSends() = withModel { gateway, model ->
        gateway.fail["botRoster"] = HermesException.Unavailable("profiles.list timed out")
        model.addGateway(remoteGateway("g1", "ws://127.0.0.1:1/api/ws").copy(name = "G1", isActive = false))
        eventually { model.stateFor("g1") == ConnectionState.Connected }
        eventually { model.chat.bots.value.rosters["g1"]?.error != null }
        val before = gateway.calls("botRoster").size
        model.chat.newSession("g1", profile = "default", select = true).join()
        val session = requireNotNull(model.chat.selected.value)
        model.chat.submit("look at @src/main.rs", session)
        gateway.emitSession(session.ref, SessionEvent.MessageComplete("ok", "completed", null, null, null, null, null))
        eventually { !session.transcript.value.sending }
        model.chat.submit("and @docs/readme.md", session)
        assertEquals("one cold read for both sends", 1, gateway.calls("botRoster").size - before)
        assertEquals(2, gateway.calls("submitPrompt").size)
    }

    @Test
    fun testTheSameBackendAddedTwiceListsItsBotsOnce() = withModel(gatewayIds = listOf("g1", "g2")) { gateway, model ->
        val profiles = listOf(profile("default"), botProfile("scout"))
        gateway.botRosters["g2"] = BotRoster(profiles = profiles, botModeProtocol = true, installId = "inst-same")
        gateway.botRosters["g1"] = BotRoster(profiles = profiles, botModeProtocol = true, installId = "inst-same")
        connect(model, gateway, "g1")
        connect(model, gateway, "g2")
        assertEquals(1, model.chat.botRoster.map { it.gatewayId }.toSet().size)
        assertEquals(2, model.chat.botRoster.size)
    }

    @Test
    fun testAReclaimedBotChatFollowsItsNewTipInPlace() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        gateway.botChats["g1/scout"] = "chat-1"
        model.chat.openBotChat(bot(model, "g1", "scout"))
        eventually { model.chat.selected.value?.ref?.sessionId == "chat-1" }
        gateway.botChats["g1/scout"] = "chat-2"
        gateway.emitGateway("g1", "session.reclaimed", """{"session_id":"rt-9","stored_session_id":"chat-1"}""")
        eventually { model.chat.selected.value?.ref?.sessionId == "chat-2" }
        assertEquals("a background reopen never mints", "openBotChat g1 scout pointer=chat-1 create=false", gateway.calls("openBotChat").last())
        eventually { gateway.calls("resumeSession").lastOrNull() == "resumeSession g1 chat-2" }
        eventually { gateway.calls("closeSession").contains("closeSession g1 chat-1") }
        assertEquals("g1::scout", model.chat.botForChat(SessionRef(gatewayId = "g1", sessionId = "chat-2"))?.id)
    }

    @Test
    fun testAnAvatarThatCannotBeDrawnOrIsTooLargeIsRefused() {
        assertEquals(BotAvatarPick.Unreadable, BotAvatarImage.pick(null))
        assertEquals(BotAvatarPick.Unreadable, BotAvatarImage.pick("GIF89a".toByteArray(Charsets.UTF_8)))
        val png = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
        assertEquals(BotAvatarPick.TooLarge, BotAvatarImage.pick(png + ByteArray(BotAvatarImage.maxBytes)))
        val encoded = "data:image/png;base64," + Base64.getEncoder().encodeToString(png)
        assertEquals(BotAvatarPick.Image(encoded), BotAvatarImage.pick(png))
        assertTrue(BotAvatarImage.bytes(encoded).contentEquals(png))
    }

    @Test
    fun testUnusedBotIgnoresRegularLastSessionInBotsView() = withModel { gateway, model ->
        connect(
            model,
            gateway,
            "g1",
            listOf(
                botProfile("default", lastSessionActive = 900.0, lastSessionPreview = "Latest normal session"),
                botProfile(
                    "scout",
                    lastActive = 100.0,
                    canonical = "chat-scout",
                    preview = "Bot reply\n  second line",
                    lastSessionActive = 950.0,
                    lastSessionPreview = "Unrelated scout CLI",
                ),
            ),
        )
        val hermes = bot(model, "g1", "default")
        val scout = bot(model, "g1", "scout")
        assertNull(hermes.activitySession)
        assertEquals("@hermes", BotRules.subtitle(hermes))
        assertEquals("@scout · Bot reply second line", BotRules.subtitle(scout))
        assertEquals(listOf("scout", "default"), model.chat.botSections().visible.flatMap { it.bots }.map { it.name })
        assertTrue(BotRules.filter(listOf(hermes, scout), query = "Latest normal", focusedGatewayId = "g1").isEmpty())
        assertTrue(BotRules.filter(listOf(hermes, scout), query = "CLI", focusedGatewayId = "g1").isEmpty())

        gateway.botRosters["g1"] = BotRoster(
            profiles = listOf(
                botProfile("default", lastSessionActive = 1200.0, lastSessionPreview = "Newer normal session"),
                botProfile("scout", lastActive = 100.0, canonical = "chat-scout", preview = "Bot reply"),
            ),
            botModeProtocol = true,
        )
        model.chat.refreshBotRoster("g1")
        assertTrue(model.chat.bots.value.unread.isEmpty())
        assertEquals("@hermes", BotRules.subtitle(bot(model, "g1", "default")))
    }

    // MARK: - Batch6ResidualTests (`Batch6Tests.swift:52-165`)

    @Test
    fun testSessionsChangedReadsTheRosterAtMostOncePerFiveSeconds() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        model.chat.setSidebarMode(SidebarMode.Bots)
        eventually { gateway.calls("botRoster").size >= 2 }
        val before = gateway.calls("botRoster").size
        repeat(3) {
            gateway.emitGateway("g1", "sessions.changed", "{}")
        }
        delay(600)
        assertEquals("read less than 5 s ago: the burst waits for the next slot", before, gateway.calls("botRoster").size)
        model.chat.botTasks.lastRosterReadMs["g1"] = System.currentTimeMillis() - 10_000L
        gateway.emitGateway("g1", "sessions.changed", "{}")
        eventually { gateway.calls("botRoster").size == before + 1 }
    }

    @Test
    fun testChangeReadsLeaveThePollAndTheWriteRefreshAlone() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        model.chat.setSidebarMode(SidebarMode.Bots)
        eventually { gateway.calls("botRoster").size >= 2 }
        model.chat.botsPaneShown(true)
        eventually { gateway.calls("botRoster").size >= 3 }
        val polled = gateway.calls("botRoster").size
        model.chat.botTasks.lastRosterReadMs["g1"] = System.currentTimeMillis() - 10_000L
        gateway.emitGateway("g1", "sessions.changed", "{}")
        delay(550)
        assertEquals("the poller reads; no change read on top", polled, gateway.calls("botRoster").size)
        model.chat.botsPaneShown(false)

        model.chat.setAppActive(false)
        gateway.emitGateway("g1", "sessions.changed", "{}")
        delay(550)
        assertEquals("nothing read while inactive", polled, gateway.calls("botRoster").size)
        model.chat.setAppActive(true)

        model.chat.botTasks.lastRosterReadMs["g1"] = System.currentTimeMillis()
        gateway.emitGateway("g1", "sessions.changed", "{}")
        model.chat.scheduleBotRosterRefresh("g1")
        eventually { gateway.calls("botRoster").size == polled + 1 }
    }

    @Test
    fun testAClickDuringCreateSendsNoIntroWithoutAReadyProvider() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        gateway.runtimeProblems["g1/scout"] = "No LLM provider"
        gateway.saveBotMetaDelayMs = 600L
        val creating = async { model.chat.createBot(BotForm(gatewayId = "g1", name = "scout")) }
        eventually { gateway.calls("saveBotMeta").size == 1 }
        model.chat.openBotChat(RosterBot(gatewayId = "g1", gatewayName = "G1", profile = botProfile("scout")))
        assertTrue("no intro for a bot that cannot run yet", gateway.calls("submitPrompt").isEmpty())
        assertEquals("botRuntimeProblem g1 scout", gateway.calls("botRuntimeProblem").firstOrNull())
        creating.await()
        assertTrue(gateway.calls("submitPrompt").isEmpty())
    }

    @Test
    fun testAClickDuringCreateStillSendsTheIntroOnce() = withModel { gateway, model ->
        connect(model, gateway, "g1")
        gateway.saveBotMetaDelayMs = 250L
        val creating = async { model.chat.createBot(BotForm(gatewayId = "g1", name = "scout")) }
        eventually { gateway.calls("saveBotMeta").size == 1 }
        model.chat.openBotChat(RosterBot(gatewayId = "g1", gatewayName = "G1", profile = botProfile("scout")))
        creating.await()
        assertEquals("the create joined the click's open", 1, gateway.calls("openBotChat").size)
        assertEquals("one intro", listOf("submitPrompt botchat-scout Hey, tell me about yourself!"), gateway.calls("submitPrompt"))
        assertTrue(model.chat.botTasks.introWanted.isEmpty())
    }

    @Test
    fun testTheInstallDedupeKeepsAConnectedGateway() = withModel(gatewayIds = listOf("g1", "g2")) { gateway, model ->
        val profiles = listOf(profile("default"), botProfile("scout"))
        connect(model, gateway, "g1", profiles, installId = "inst-same")
        connect(model, gateway, "g2", profiles, installId = "inst-same")
        model.disconnect("g1")
        eventually { model.stateFor("g1") == ConnectionState.Disconnected }
        assertEquals(setOf("g2"), model.chat.botRoster.map { it.gatewayId }.toSet())
        assertTrue(model.chat.botRoster.all { it.reachable })
    }

    @Test
    fun testAReclaimDoesNotRetargetWhileTheUserOpensTheBot() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout", canonical = "chat-1")))
        gateway.botChats["g1/scout"] = "chat-1"
        model.chat.openBotChat(bot(model, "g1", "scout"))
        gateway.botChats["g1/scout"] = "chat-2"
        gateway.backgroundOpenDelayMs = 250L
        gateway.emitGateway("g1", "session.reclaimed", """{"session_id":"rt-9","stored_session_id":"chat-1"}""")
        eventually { gateway.calls("openBotChat").any { it.endsWith("create=false") } }
        model.chat.openBotChat(bot(model, "g1", "scout"))
        delay(350)
        assertEquals(1, model.chat.sessions.value.keys.count { it.sessionId == "chat-2" })
    }

    @Test
    fun testARemoteTagThatNamesALocalBotIsNotOffered() = withModel(gatewayIds = listOf("g1", "g2")) { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("cos", title = "CoS Bot")))
        connect(model, gateway, "g2", listOf(profile("default"), botProfile("cos"), botProfile("writer")))
        val live = ProfileScope(gatewayId = "g1", profile = "default")
        val items = BotRules.mentionCompletions(query = "", roster = model.chat.botRoster, live = live).map { it.insert }
        assertTrue(items.contains("@cos-bot") && items.contains("@writer"))
        assertFalse("g2's @cos resolves to g1's CoS Bot here", items.contains("@cos"))
        assertEquals(
            listOf("g1::cos"),
            BotRules.resolveMentions("@cos", roster = model.chat.botRoster.filter { it.gatewayId == "g1" }, live = live).map { it.id },
        )
    }

    // MARK: - CapabilitiesTests Bots section (`Batch6Tests.swift:521-593`)

    @Test
    fun testBotPicksSendOnlyTheSectionsTheUserChanged() {
        var picks = BotCapabilityPicks(
            skills = listOf(CapabilityPick(name = "notes", enabled = true, label = "")),
            toolsets = listOf(
                CapabilityPick(name = "web", enabled = true, label = ""),
                CapabilityPick(name = "terminal", enabled = true, label = ""),
            ),
            mcp = listOf(CapabilityPick(name = "docs", enabled = false, label = "")),
        )
        assertEquals(ProfileConfigureRequest(), picks.applying(ProfileConfigureRequest()))
        picks = picks.withSet(BotCapabilityKind.TOOLSETS, "terminal", false)
        assertEquals(listOf("web"), picks.applying(ProfileConfigureRequest()).enabledToolsets)
        picks = picks.withSet(BotCapabilityKind.TOOLSETS, "terminal", true)
        assertEquals("all on clears the pin", emptyList<String>(), picks.applying(ProfileConfigureRequest()).enabledToolsets)
        picks = picks.withSet(BotCapabilityKind.SKILLS, "notes", false)
        picks = picks.withSet(BotCapabilityKind.MCP, "docs", true)
        val request = picks.applying(ProfileConfigureRequest())
        assertEquals(listOf("notes"), request.disabledSkills)
        assertEquals(listOf("docs"), request.enabledMcpServers)
    }

    @Test
    fun testBotPicksKeepTheToolsetsTheSheetDoesNotShowInThePin() {
        fun row(name: String, on: Boolean) = CapabilityPick(name = name, enabled = on, label = "")
        fun details(moa: Boolean) = ProfileDetails(
            name = "p",
            description = "",
            soul = "",
            modelProvider = "",
            model = "",
            skills = emptyList(),
            toolsets = listOf(row("web", true), row("terminal", true), row("moa", moa)),
            mcpServers = emptyList(),
            toolsetsPinned = true,
        )
        var on = botCapabilityPicksFrom(details(true))
        assertEquals("hidden in the sheet only", listOf("web", "terminal"), on.visibleToolsets.map { it.name })
        on = on.withSet(BotCapabilityKind.TOOLSETS, "terminal", false)
        assertEquals("moa stays on", listOf("web", "moa"), on.applying(ProfileConfigureRequest()).enabledToolsets)

        var off = botCapabilityPicksFrom(details(false))
        off = off.withSet(BotCapabilityKind.TOOLSETS, "terminal", false)
        off = off.withSet(BotCapabilityKind.TOOLSETS, "terminal", true)
        assertEquals("every shown row on is not `[]` while moa is off", listOf("web", "terminal"), off.applying(ProfileConfigureRequest()).enabledToolsets)
    }

    @Test
    fun testEditingABotSavesItsPicksInstallsFromTheHubAndSetsUpMcp() = withModel { gateway, model ->
        connect(model, gateway, "g1", listOf(profile("default"), botProfile("scout")))
        val scout = bot(model, "g1", "scout")
        val original = BotForm(gatewayId = "g1", name = "scout")
        var picks = BotCapabilityPicks(
            skills = emptyList(),
            toolsets = listOf(
                CapabilityPick(name = "web", enabled = true, label = ""),
                CapabilityPick(name = "terminal", enabled = true, label = ""),
            ),
            mcp = emptyList(),
        )
        picks = picks.withSet(BotCapabilityKind.TOOLSETS, "web", false)
        val edited = original.copy(capabilities = picks)
        val result = model.chat.saveBot(scout, form = edited, original = original)
        assertEquals(BotSaveResult.Done, result)
        assertEquals(listOf("terminal"), gateway.configureRequests.lastOrNull()?.second?.enabledToolsets)
        assertEquals("g1/scout", gateway.configureRequests.lastOrNull()?.first)

        val hits = model.chat.botHubSearch(gatewayId = "g1", query = "arx")
        assertEquals(listOf("arxiv"), hits.map { it.name })
        val installRes = model.chat.botHubInstall(scout, name = "arxiv")
        assertTrue(installRes.isSuccess)
        assertEquals(listOf("skillsManageInstall g1 scout arxiv"), gateway.calls("skillsManageInstall"))

        val catalog = model.chat.botMcpCatalog(scout)
        val entry = requireNotNull(catalog.firstOrNull())
        val setup = model.chat.setUpBotMcp(scout, entry = entry, keys = mapOf("GITHUB_TOKEN" to " ghp_x "))
        assertEquals(true, setup.first)
        assertEquals("Connected: 1 tool", setup.second)
        assertEquals(listOf("mcpAddServer g1 scout github url=- command=- preset=github"), gateway.calls("mcpAddServer"))
        assertEquals(listOf("mcpSetApiKey scout github GITHUB_TOKEN"), gateway.calls("mcpSetApiKey"))
        assertEquals(listOf("ghp_x"), gateway.apiKeysSent)
    }

    // MARK: - Helpers & FakeGatewayClient (`TestDoubles.swift`)

    private fun profile(name: String, isDefault: Boolean = name == "default") = ProfileSummary(
        name = name,
        displayName = null,
        isDefault = isDefault,
        model = null,
        provider = null,
        description = null,
        path = null,
        hasAvatar = false,
        previousNames = emptyList(),
        canonicalSession = null,
        lastSession = null,
        botMeta = null,
        uiMetaJson = null,
        botMetaRevision = null,
    )

    private fun botProfile(
        name: String,
        title: String? = null,
        hidden: Boolean = false,
        pinned: Boolean = false,
        lastActive: Double? = null,
        canonical: String? = null,
        preview: String? = null,
        lastSessionActive: Double? = null,
        lastSessionPreview: String? = null,
        previous: List<String> = emptyList(),
    ): ProfileSummary {
        val meta = if (title != null || hidden || pinned) {
            BotMeta(title = title, hidden = hidden, pinned = pinned)
        } else {
            null
        }
        val canonicalSession = canonical?.let { id ->
            BotSession(
                id = id,
                resolvedId = id,
                title = "Bot Chat",
                rootTitle = "Bot Chat",
                preview = preview,
                lastActive = lastActive,
                messageCount = 1u,
                liveMessageCount = 1u,
            )
        }
        val lastTs = lastSessionActive ?: if (canonical == null) lastActive else null
        val lastSession = lastTs?.let { ts ->
            BotSession(
                id = "last-$name",
                resolvedId = null,
                title = "t",
                rootTitle = null,
                preview = lastSessionPreview ?: "p",
                lastActive = ts,
                messageCount = 1u,
                liveMessageCount = 1u,
            )
        }
        return ProfileSummary(
            name = name,
            displayName = null,
            isDefault = name == "default",
            model = null,
            provider = null,
            description = null,
            path = null,
            hasAvatar = false,
            previousNames = previous,
            canonicalSession = canonicalSession,
            lastSession = lastSession,
            botMeta = meta,
            uiMetaJson = null,
            botMetaRevision = 0L,
        )
    }

    private suspend fun connect(
        model: AppModel,
        gateway: BotsFakeGateway,
        id: String,
        roster: List<ProfileSummary>? = null,
        installId: String? = null,
    ) {
        if (roster != null) {
            gateway.botRosters[id] = BotRoster(profiles = roster, botModeProtocol = true, installId = installId)
        }
        model.addGateway(
            remoteGateway(id, "ws://127.0.0.1:1/api/ws").copy(
                name = id.uppercase(),
                isActive = false,
            ),
        )
        eventually { model.stateFor(id) == ConnectionState.Connected }
        eventually { model.chat.bots.value.rosters[id]?.value != null }
    }

    private fun bot(model: AppModel, gatewayId: String, name: String): RosterBot =
        requireNotNull(model.chat.bot("$gatewayId::$name")) { "Bot $gatewayId::$name not in roster" }

    /** Leaves [ref]'s chat on the device as an earlier visit would have. */
    private suspend fun saveCopy(model: AppModel, ref: SessionRef, profile: String, text: String) {
        model.chat.chatCache.saveTranscript(ref, profile) {
            "Bot Chat" to listOf(ChatMessage(ChatMessage.Role.User, text))
        }
        model.chat.chatCache.flush()?.join()
        assertNotNull(model.chat.chatCache.readTranscript(ref, profile))
    }

    private fun userTexts(session: ChatSession): List<String> =
        session.transcript.value.entries.filterIsInstance<ChatMessage>()
            .filter { it.role == ChatMessage.Role.User }
            .map { it.text }

    private suspend fun openSession(model: AppModel, gatewayId: String, sessionId: String): SessionRef {
        eventually { model.stateFor(gatewayId) == ConnectionState.Connected }
        model.chat.openSession(gatewayId, sessionId, "default").join()
        val ref = SessionRef(gatewayId, sessionId)
        eventually { model.chat.sessions.value[ref]?.transcript?.value?.loading == false }
        return ref
    }

    private suspend fun eventually(timeoutMs: Long = 3_000L, condition: () -> Boolean) {
        val steps = (timeoutMs / 10L).toInt().coerceAtLeast(1)
        repeat(steps) {
            if (condition()) return
            delay(10)
        }
        assertTrue("Condition was not met within ${timeoutMs}ms", condition())
    }

    private fun withModel(
        gatewayIds: List<String> = emptyList(),
        cache: ChatCacheStore = NoChatCacheStore,
        block: suspend kotlinx.coroutines.CoroutineScope.(BotsFakeGateway, AppModel) -> Unit,
    ) {
        Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
            runBlocking(dispatcher) {
                val manager = MultiGatewayManager(directory.newFolder().absolutePath)
                val core = HermesClient(manager)
                val gateway = BotsFakeGateway(core)
                val model = AppModel(manager, gateway, mainDispatcher = dispatcher, ioDispatcher = dispatcher, chatCacheStore = cache)
                try {
                    withTimeout(15_000) { block(gateway, model) }
                } finally {
                    model.close()
                    core.close()
                    manager.close()
                }
            }
        }
    }

    internal class BotsFakeGateway(core: HermesClientInterface) : HermesClientInterface by core {
        private lateinit var listener: GatewayListener
        val callLog = mutableListOf<String>()
        val submitted = mutableListOf<Pair<SessionRef, String>>()
        val submittedAttachmentCounts = mutableListOf<Int>()
        val fail = mutableMapOf<String, Exception>()

        val botRosters = mutableMapOf<String, BotRoster>()
        val botChats = mutableMapOf<String, String>()
        val runtimeProblems = mutableMapOf<String, String>()
        val storedRoutines = mutableMapOf<String, MutableList<RoutineJob>>()
        val createRequests = mutableListOf<ProfileCreateRequest>()
        val configureRequests = mutableListOf<Pair<String, ProfileConfigureRequest>>()
        val metaPatches = mutableListOf<Pair<String, BotMetaPatch>>()
        val apiKeysSent = mutableListOf<String>()
        var guardedProfileModels = emptySet<String>()
        var metaOutcome: BotMetaSaveOutcome = BotMetaSaveOutcome.Persisted(revision = 1L)
        var botChatUntitled = false
        var openBotChatDelayMs: Long = 0L
        var botOpenGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null
        var failBotOpen = false
        var resumeGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null
        var backgroundOpenDelayMs: Long = 0L
        var saveBotMetaDelayMs: Long = 0L

        fun calls(prefix: String): List<String> =
            callLog.filter { it == prefix || it.startsWith("$prefix ") }

        private fun record(call: String) {
            callLog += call
            fail[call.substringBefore(' ')]?.let { throw it }
        }

        fun emitSession(ref: SessionRef, event: SessionEvent) =
            listener.onSessionEvent(ref.gatewayId, ref.sessionId, event)

        fun emitGateway(gatewayId: String, type: String, payloadJson: String) =
            listener.onGatewayEvent(gatewayId, type, payloadJson)

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override fun hasRestAccess(gatewayId: String): Boolean = true

        override suspend fun connect(gatewayId: String) = record("connect $gatewayId")

        override suspend fun closeSession(gatewayId: String, sessionId: String) =
            record("closeSession $gatewayId $sessionId")

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> {
            record("sidebar $gatewayId")
            return listOf(
                ProfileSessions(
                    ProfileSummary("default", null, true, null, null),
                    sessions = listOf(SessionSummary("s1", "default", "S1", 4u, null, 1u, false, null, null, "gui")),
                    error = null,
                ),
            )
        }

        override suspend fun createSession(
            gatewayId: String,
            profile: String?,
            options: CreateSessionOptions,
        ): SessionSnapshot {
            record("createSession $gatewayId ${profile ?: "default"}")
            val id = "new-${callLog.size}"
            return SessionSnapshot(
                sessionId = id,
                storedSessionId = id,
                profile = profile ?: "default",
                running = false,
                revision = 1L,
                executionGeneration = 1L,
                messageCount = 0u,
                messages = emptyList(),
                pending = emptyList(),
                info = emptySessionInfo.copy(title = options.title),
            )
        }

        override suspend fun resumeSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            includeMessages: Boolean,
        ): SessionSnapshot {
            record("resumeSession $gatewayId $sessionId")
            resumeGate?.await()
            val row = TranscriptMessage("user", "History", null, null, null, null, null, 1L, null)
            return SessionSnapshot(
                sessionId = sessionId,
                storedSessionId = sessionId,
                profile = profile ?: "default",
                running = false,
                revision = 1L,
                executionGeneration = 1L,
                messageCount = 1u,
                messages = listOf(row),
                pending = emptyList(),
                info = emptySessionInfo.copy(title = "S1"),
            )
        }

        override suspend fun submitPrompt(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            text: String,
            attachments: List<PromptAttachment>,
        ): SubmitReceipt {
            record("submitPrompt $sessionId $text")
            submittedAttachmentCounts += attachments.size
            submitted += SessionRef(gatewayId, sessionId) to text
            return SubmitReceipt("adm-1", "started", "sub-1", 1)
        }

        override suspend fun compressSession(
            gatewayId: String,
            sessionId: String,
            profile: String?,
            focus: String?,
        ): CompressOutcome {
            record("compressSession $sessionId focus=${focus ?: "-"}")
            return CompressOutcome(sessionId, sessionId, "compressed", 2u, emptyList())
        }

        override suspend fun respondSudo(gatewayId: String, requestId: String, password: String) {
            record("respondSudo $requestId")
        }

        override suspend fun fsReadText(
            gatewayId: String,
            profile: String?,
            sessionId: String?,
            root: String,
            path: String,
        ): FsTextFile {
            record("fsReadText $path")
            return FsTextFile(path = path, text = "readme", byteSize = 6u, truncated = false, binary = false, mimeType = "text/plain", language = "markdown")
        }

        override suspend fun completePath(
            gatewayId: String,
            sessionId: String?,
            profile: String?,
            word: String,
        ): CompletionResult {
            record("completePath $word")
            return CompletionResult(
                items = emptyList(),
                replaceFrom = null,
            )
        }

        // MARK: - Bot RPCs (`TestDoubles.swift:591-699`)

        override suspend fun botRoster(gatewayId: String): BotRoster {
            record("botRoster $gatewayId")
            return botRosters[gatewayId] ?: BotRoster(
                profiles = listOf(ProfileSummary("default", null, true, null, null)),
                botModeProtocol = true,
                installId = null,
            )
        }

        override suspend fun describeProfile(gatewayId: String, name: String): ProfileDetails {
            record("describeProfile $gatewayId $name")
            return ProfileDetails(
                name = name,
                description = "about $name",
                soul = "# $name",
                modelProvider = "acme",
                model = "base",
            )
        }

        override suspend fun configureProfile(
            gatewayId: String,
            name: String,
            request: ProfileConfigureRequest,
        ): ProfileConfigureOutcome {
            record("configureProfile $gatewayId $name")
            configureRequests += "$gatewayId/$name" to request
            val model = request.model
            if (model != null && model in guardedProfileModels && !request.confirmExpensiveModel) {
                return ProfileConfigureOutcome(
                    ok = false,
                    applied = emptyMap(),
                    confirmRequired = true,
                    confirmMessage = "$model is expensive.",
                )
            }
            return ProfileConfigureOutcome(
                ok = true,
                applied = mapOf("soul" to true, "description" to true, "model" to true),
                confirmRequired = false,
                confirmMessage = null,
            )
        }

        override suspend fun saveBotMeta(
            gatewayId: String,
            name: String,
            patch: BotMetaPatch,
        ): BotMetaSaveOutcome {
            record("saveBotMeta $gatewayId $name")
            if (saveBotMetaDelayMs > 0L) delay(saveBotMetaDelayMs)
            metaPatches += "$gatewayId/$name" to patch
            if (metaOutcome is BotMetaSaveOutcome.Persisted) {
                val roster = botRosters[gatewayId]
                if (roster != null) {
                    val idx = roster.profiles.indexOfFirst { it.name == name }
                    if (idx >= 0) {
                        val old = roster.profiles[idx].botMeta ?: BotMeta()
                        val next = old.copy(
                            title = patch.title ?: old.title,
                            description = patch.description ?: old.description,
                            color = patch.color ?: old.color,
                            custom = patch.custom ?: old.custom,
                            hidden = patch.hidden ?: old.hidden,
                            pinned = patch.pinned ?: old.pinned,
                            imageKind = patch.imageKind ?: old.imageKind,
                            created = patch.created ?: old.created,
                        )
                        val updated = roster.profiles.toMutableList()
                        updated[idx] = updated[idx].copy(botMeta = next)
                        botRosters[gatewayId] = roster.copy(profiles = updated)
                    }
                }
            }
            return metaOutcome
        }

        override suspend fun createProfile(
            gatewayId: String,
            request: ProfileCreateRequest,
        ): ProfileCreateOutcome {
            record("createProfile $gatewayId ${request.name} clone=${request.cloneFrom ?: "-"}")
            createRequests += request
            val existing = botRosters[gatewayId]?.profiles ?: listOf(ProfileSummary("default", null, true, null, null))
            val added = ProfileSummary(
                name = request.name,
                displayName = null,
                isDefault = false,
                model = request.model,
                provider = request.provider,
                description = request.description,
                path = "/p/${request.name}",
                hasAvatar = false,
                previousNames = emptyList(),
                canonicalSession = null,
                lastSession = null,
                botMeta = null,
                uiMetaJson = null,
                botMetaRevision = 0L,
            )
            botRosters[gatewayId] = BotRoster(
                profiles = existing + added,
                botModeProtocol = botRosters[gatewayId]?.botModeProtocol ?: true,
                installId = botRosters[gatewayId]?.installId,
            )
            return ProfileCreateOutcome(
                name = request.name,
                path = "/p/${request.name}",
                soulWritten = request.soul != null,
                modelSet = request.model != null,
                warnings = emptyList(),
                receipt = null,
                receiptUnreadable = false,
            )
        }

        override suspend fun botRuntimeProblem(gatewayId: String, profile: String): String? {
            record("botRuntimeProblem $gatewayId $profile")
            return runtimeProblems["$gatewayId/$profile"]
        }

        override suspend fun setProfileAvatar(gatewayId: String, name: String, dataUrl: String?): ULong {
            record("setProfileAvatar $gatewayId $name ${if (dataUrl == null) "clear" else "set"}")
            return (dataUrl?.length ?: 0).toULong()
        }

        override suspend fun getProfileAvatar(gatewayId: String, name: String): ProfileAsset {
            record("getProfileAvatar $gatewayId $name")
            return ProfileAsset(found = false, mime = null, size = null, data = null)
        }

        override suspend fun deleteProfile(gatewayId: String, name: String): ProfileDeleteOutcome {
            record("deleteProfile $gatewayId $name")
            val roster = botRosters[gatewayId]
            if (roster != null) {
                botRosters[gatewayId] = roster.copy(profiles = roster.profiles.filterNot { it.name == name })
            }
            return ProfileDeleteOutcome(alreadyAbsent = false, settlementPending = false, retryCommand = null)
        }

        override suspend fun botRoutines(gatewayId: String, profile: String): RoutineList {
            record("botRoutines $gatewayId $profile")
            return RoutineList(
                jobs = storedRoutines["$gatewayId/$profile"]?.toList().orEmpty(),
                scoped = profile,
                pausedLegacy = emptyList(),
            )
        }

        override suspend fun botRoutineAction(
            gatewayId: String,
            profile: String,
            jobId: String,
            action: RoutineAction,
        ): RoutineJob? {
            val word = when (action) {
                RoutineAction.PAUSE -> "pause"
                RoutineAction.RESUME -> "resume"
                RoutineAction.REMOVE -> "remove"
            }
            record("botRoutineAction $gatewayId $profile $jobId $word")
            val jobs = storedRoutines["$gatewayId/$profile"] ?: return null
            if (action == RoutineAction.REMOVE) {
                jobs.removeAll { it.jobId == jobId }
                return null
            }
            val i = jobs.indexOfFirst { it.jobId == jobId }
            if (i < 0) return null
            jobs[i] = jobs[i].copy(enabled = action == RoutineAction.RESUME)
            return jobs[i]
        }

        override suspend fun openBotChat(
            gatewayId: String,
            profile: String,
            canonicalSessionId: String?,
            create: Boolean,
        ): BotChatOpen? {
            record("openBotChat $gatewayId $profile pointer=${canonicalSessionId ?: "-"} create=$create")
            botOpenGate?.await()
            if (failBotOpen) error("Open failed")
            if (create && openBotChatDelayMs > 0L) delay(openBotChatDelayMs)
            if (!create && backgroundOpenDelayMs > 0L) delay(backgroundOpenDelayMs)
            val existing = botChats["$gatewayId/$profile"]
            if (existing != null) {
                return BotChatOpen(
                    sessionId = existing,
                    registryId = existing,
                    created = false,
                    titled = true,
                    adopted = false,
                    snapshot = null,
                    messageCount = 2u,
                )
            }
            if (!create) return null
            val id = "botchat-$profile"
            val snapshot = SessionSnapshot(
                sessionId = id,
                storedSessionId = id,
                profile = profile,
                running = false,
                revision = 1L,
                executionGeneration = 1L,
                messageCount = 0u,
                messages = emptyList(),
                pending = emptyList(),
                info = emptySessionInfo.copy(title = "Bot Chat"),
            )
            return BotChatOpen(
                sessionId = id,
                registryId = id,
                created = true,
                titled = !botChatUntitled,
                adopted = false,
                snapshot = snapshot,
                messageCount = 0u,
            )
        }

        // MARK: - Bot Capability Picks, Skills Hub & MCP Setup RPCs

        override suspend fun skillsManageSearch(gatewayId: String, query: String): List<SkillHubHit> {
            record("skillsManageSearch $gatewayId $query")
            return listOf(
                SkillHubHit(
                    name = "arxiv",
                    description = "Search arXiv",
                ),
            )
        }

        override suspend fun skillsManageInstall(
            gatewayId: String,
            profile: String?,
            name: String,
        ): String {
            record("skillsManageInstall $gatewayId ${profile ?: "-"} $name")
            return name
        }

        override suspend fun mcpCatalog(gatewayId: String, profile: String): List<McpCatalogEntry> {
            record("mcpCatalog $gatewayId $profile")
            return listOf(
                McpCatalogEntry(
                    name = "github",
                    description = "Repos",
                    installed = false,
                    enabled = false,
                    requires = listOf("GITHUB_TOKEN"),
                    transport = "stdio",
                ),
            )
        }

        override suspend fun mcpAddServer(
            gatewayId: String,
            profile: String,
            draft: McpServerDraft,
        ): McpServer {
            record("mcpAddServer $gatewayId $profile ${draft.name} url=${draft.url ?: "-"} command=${draft.command ?: "-"} preset=${draft.preset ?: "-"}")
            return McpServer(
                name = draft.name,
                transport = "stdio",
                url = draft.url,
                command = draft.command,
                args = draft.args,
                envKeys = emptyList(),
                auth = null,
                oauthTokensPresent = null,
                enabled = true,
                plugin = null,
            )
        }

        override suspend fun mcpSetApiKey(
            gatewayId: String,
            profile: String,
            name: String,
            envVar: String?,
            value: String,
        ): String {
            val variable = envVar ?: "MCP_KEY"
            record("mcpSetApiKey $profile $name $variable")
            apiKeysSent += value
            return variable
        }

        override suspend fun mcpTestServer(
            gatewayId: String,
            profile: String,
            name: String,
        ): McpTestOutcome {
            record("mcpTestServer $profile $name")
            return McpTestOutcome(
                ok = true,
                error = null,
                tools = listOf(McpTool(name = "search", description = "Search")),
                prompts = null,
                resources = null,
                oauthNeeded = false,
            )
        }
    }
}
