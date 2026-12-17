package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.RelayLinksState
import tech.route.angelos.android.core.TelegramOnboardingStatus
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.delay
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** Settings ▸ Messaging: the Messaging cases of `Batch8MessagingWebhooksTests.swift`, and their scope guards. */
class SettingsMessagingTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val default = ProfileScope("g1", "default")
    private val work = ProfileScope("g1", "work")

    private fun SettingsMessagingState.telegram() = platform("telegram")!!

    @Test
    fun platformsSaveOnlyTheirEditsWipePasswordDraftsAndClearASavedOneAfterAConfirmation() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val messaging = settings.messaging
        val opened = mutableListOf<String>()
        settings.browser = ExternalBrowser { opened += it; true }
        settings.openPane(SettingsPaneId.Messaging)
        assertEquals(SettingsPage.Messaging, settings.shell.value.page)
        settings.selectScope(default)

        messaging.load()
        assertEquals(
            setOf("messagingPlatformsList g1 default", "pairingList g1 default", "messagingRelayLinks g1 default"),
            fake.calls.filter { it.startsWith("messaging") || it.startsWith("pairing") }.toSet(),
        )
        messaging.load()
        assertEquals("loaded once; only a forced read asks again", 1, fake.calls("messagingPlatformsList").size)
        val token = messaging.state.value.telegram().envVars.first { it.key == "TELEGRAM_BOT_TOKEN" }
        assertTrue(token.isSet)
        assertEquals("", token.value)
        assertEquals("1234••••90", token.redactedPreview)
        assertTrue("saved values are never seeded into the edits", messaging.state.value.edits.isEmpty())
        // Team Relay offers the platforms the gateway marks `relay_fronted` (`messaging.py:303`).
        assertEquals(listOf("telegram"), messaging.state.value.relayFrontedPlatforms.map { it.id })

        // The allowlist adds each entry once, and removes one.
        messaging.addAllowlistEntry("telegram", "TELEGRAM_ALLOWED_USERS", "333333, 222222")
        assertEquals(listOf("111111", "222222", "333333"), messaging.allowlistEntries("telegram", "TELEGRAM_ALLOWED_USERS"))
        messaging.removeAllowlistEntry("telegram", "TELEGRAM_ALLOWED_USERS", "111111")
        messaging.setEdit("telegram", "TELEGRAM_BOT_TOKEN", "tg_bot_secret_999")
        assertFalse("a password draft never prints", messaging.state.value.toString().contains("tg_bot_secret_999"))

        // Save sends only the edits (the untouched proxy stays out); the password leaves memory.
        assertTrue(messaging.save(messaging.state.value.telegram()))
        assertEquals(
            listOf("messagingPlatformUpdate g1 default telegram enabled=null env=TELEGRAM_BOT_TOKEN,TELEGRAM_ALLOWED_USERS clear="),
            fake.calls("messagingPlatformUpdate"),
        )
        assertTrue(fake.calls.none { it.contains("tg_bot_secret_999") })
        assertEquals("tg_bot_secret_999", fake.submittedEnv["telegram"]!!.first { it.key == "TELEGRAM_BOT_TOKEN" }.value)
        assertTrue("the gateway has the edits: the page follows it", messaging.state.value.edits.isEmpty())
        assertEquals(listOf("222222", "333333"), messaging.allowlistEntries("telegram", "TELEGRAM_ALLOWED_USERS"))
        assertTrue(messaging.state.value.notice!!.contains("Restart the gateway manually"))
        assertNull(messaging.state.value.savingPlatformId)

        // Leaving the pane wipes an unsaved password draft; a plain edit stays (Owner Decision 3).
        messaging.setEdit("telegram", "TELEGRAM_BOT_TOKEN", "tg_unsaved_secret_abc")
        messaging.setEdit("telegram", "TELEGRAM_PROXY_URL", "http://proxy.test")
        settings.openPane(SettingsPaneId.Webhooks)
        assertNull(messaging.state.value.editedValue("telegram", "TELEGRAM_BOT_TOKEN"))
        assertEquals("http://proxy.test", messaging.state.value.editedValue("telegram", "TELEGRAM_PROXY_URL"))
        settings.openPane(SettingsPaneId.Messaging)

        // Clearing a saved password asks first (Owner Decision 2); cancelling sends nothing.
        val telegram = messaging.state.value.telegram()
        messaging.requestClearEnv(telegram, telegram.envVars.first { it.key == "TELEGRAM_BOT_TOKEN" })
        val target = messaging.state.value.pendingClearEnv!!
        assertEquals("Bot Token", target.label)
        messaging.cancelClearEnv()
        assertEquals(1, fake.calls("messagingPlatformUpdate").size)
        assertTrue(messaging.confirmClearEnv(target))
        assertEquals("messagingPlatformUpdate g1 default telegram enabled=null env= clear=TELEGRAM_BOT_TOKEN", fake.calls("messagingPlatformUpdate").last())
        assertFalse(messaging.state.value.telegram().envVars.first { it.key == "TELEGRAM_BOT_TOKEN" }.isSet)

        // Test connection keeps its result and who may message it; the setup guide opens outside.
        val result = messaging.test(telegram)
        assertEquals("allowlist", result?.authPosture)
        assertEquals(result, messaging.state.value.platformTestResults["telegram"])
        assertEquals("Telegram: Bot verified (@hermes_bot) (auth posture: allowlist)", messaging.state.value.notice)
        assertNull(messaging.state.value.testingPlatformId)
        assertTrue(settings.openValidatedExternalUrl(telegram.docsUrl!!))
        assertEquals(listOf("https://docs.example.com/messaging/telegram"), opened)

        // A 409 (the token runs on another profile) shows and changes nothing.
        fake.messagingConflict = "Bot token is already active on another profile (409)"
        assertFalse(messaging.setEnabled(messaging.state.value.telegram(), false))
        assertTrue(messaging.state.value.error!!.contains("409"))
        assertTrue(messaging.state.value.telegram().enabled)
        assertNull(messaging.state.value.savingPlatformId)
    }

    @Test
    fun aSaveWithNoChangesSendsNothingAnEmptiedValueClearsAndAHotGatewayNeedsNoRestart() = settingsPagesWithModel(
        directory,
        configure = { it.messagingHotServed = true },
    ) { fake, model ->
        val messaging = model.settings.messaging
        model.settings.selectScope(default)
        messaging.load()

        assertTrue(messaging.save(messaging.state.value.telegram()))
        assertEquals("No changes to save for Telegram.", messaging.state.value.notice)
        assertTrue(fake.calls("messagingPlatformUpdate").isEmpty())

        // A blank password keeps the saved one; an emptied list clears it; a blank unset value is no change.
        messaging.setEdit("telegram", "TELEGRAM_BOT_TOKEN", "   ")
        messaging.setEdit("telegram", "TELEGRAM_ALLOWED_USERS", "")
        messaging.setEdit("telegram", "TELEGRAM_PROXY_URL", " ")
        assertTrue(messaging.save(messaging.state.value.telegram()))
        assertEquals(
            listOf("messagingPlatformUpdate g1 default telegram enabled=null env= clear=TELEGRAM_ALLOWED_USERS"),
            fake.calls("messagingPlatformUpdate"),
        )
        assertEquals("Saved Telegram configuration.", messaging.state.value.notice)

        val discord = messaging.state.value.platform("discord")!!
        assertTrue(messaging.setEnabled(discord, true))
        assertEquals("Enabled Discord.", messaging.state.value.notice)
        assertTrue(messaging.state.value.platform("discord")!!.enabled)
    }

    @Test
    fun teamRelayPortalModePollAndUnlinkAfterAConfirmation() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val messaging = settings.messaging
        fake.relayByScope["g1/default"] = RelayLinksState("portal", "https://portal.example.com/relay", emptyList())
        settings.selectScope(default)
        messaging.load()
        assertEquals("portal", messaging.state.value.relayLinks?.value?.managedBy)

        // Upstream's states: `pending`, then `inactive` once used (`types/hermes.ts:415-419`).
        fake.relayByScope.remove("g1/default")
        fake.relayPollStates["g1/default"] = ArrayDeque(listOf("pending", "inactive"))
        messaging.load(force = true)
        assertTrue(messaging.startRelayLink("telegram", pollIntervalMs = 10))
        val active = messaging.state.value.activeRelayLink!!
        assertEquals("Telegram", active.platformName)
        assertFalse("the code never prints", active.toString().contains("LINK-1234"))
        assertFalse(messaging.state.value.relayBusy)
        settingsEventually("the link completes") {
            messaging.state.value.activeRelayLink == null &&
                messaging.state.value.relayLinks?.value?.platforms.orEmpty().flatMap { it.accounts }.any { it.platformUserId == "445566" }
        }
        assertEquals("Telegram account linked. Message the bot to talk to your agent.", messaging.state.value.notice)

        // Unlinking asks first.
        val linked = messaging.state.value.relayLinks!!.value!!.platforms.flatMap { it.accounts }.single()
        messaging.requestUnlinkRelay(linked)
        assertEquals(linked, messaging.state.value.pendingUnlinkRelay)
        assertTrue(fake.calls("messagingRelayUnlink").isEmpty())
        messaging.cancelUnlinkRelay()
        assertTrue(messaging.confirmUnlinkRelay(linked))
        assertEquals(listOf("messagingRelayUnlink g1 default telegram 445566"), fake.calls("messagingRelayUnlink"))
        assertEquals("Unlinked relayuser from Team Relay.", messaging.state.value.notice)

        // `inactive` with no new account: the code was not used (`relay-link.tsx:155-164`).
        fake.relayRedeemsCode = false
        fake.relayPollStates["g1/default"] = ArrayDeque(listOf("inactive"))
        messaging.startRelayLink("telegram", pollIntervalMs = 10)
        settingsEventually("an unused code ends the wait") { messaging.state.value.activeRelayLink == null }
        assertTrue(messaging.state.value.notice!!.contains("no new account appeared"))

        // `refused` ends it with an error.
        fake.relayPollStates["g1/default"] = ArrayDeque(listOf("refused"))
        messaging.startRelayLink("telegram", pollIntervalMs = 10)
        settingsEventually("a refused code ends the wait") { messaging.state.value.activeRelayLink == null }
        assertEquals("Telegram refused the link. Get a new code and try again.", messaging.state.value.error)

        // Stop waiting ends the poll.
        fake.relayPollStates["g1/default"] = ArrayDeque(List(50) { "pending" })
        messaging.startRelayLink("telegram", pollIntervalMs = 10)
        settingsEventually("two polls") { fake.calls("messagingRelayLinkState").size >= 6 }
        messaging.dismissActiveRelayLink()
        val polls = fake.calls("messagingRelayLinkState").size
        delay(80)
        assertEquals("no poll after Stop waiting", polls, fake.calls("messagingRelayLinkState").size)
        assertNull(messaging.state.value.activeRelayLink)
    }

    @Test
    fun telegramSetupPollsSeedsTheOwnerChecksIdsConnectsAndEnds() = settingsPagesWithModel(directory) { fake, model ->
        val messaging = model.settings.messaging
        model.settings.selectScope(default)
        messaging.presentTelegramSetup()
        assertTrue(messaging.state.value.isTelegramSetupPresented)
        // Upstream's statuses: `waiting`, then `ready` (`messaging.py:906-926`).
        fake.telegramStatuses += TelegramOnboardingStatus("waiting", null, null, null)
        fake.telegramStatuses += TelegramOnboardingStatus("ready", "hermes_demo_bot", "555666777", null)

        assertTrue(messaging.startTelegramOnboarding(" DemoBot ", pollIntervalMs = 10))
        assertEquals(listOf("telegramOnboardingStart g1 default DemoBot"), fake.calls("telegramOnboardingStart"))
        val started = messaging.state.value.activeTelegramOnboarding!!
        assertEquals("waiting", started.status.status)
        assertFalse(started.canApply)
        assertFalse("the QR never prints", started.toString().contains("BotFather"))
        assertFalse(messaging.state.value.telegramOnboardingBusy)
        settingsEventually("Telegram confirms") { messaging.state.value.activeTelegramOnboarding?.status?.status == "ready" }
        assertTrue(messaging.state.value.activeTelegramOnboarding!!.canApply)
        val polls = fake.calls("telegramOnboardingStatus").size
        delay(60)
        assertEquals("no polling after ready", polls, fake.calls("telegramOnboardingStatus").size)

        // The owner joins the list; a non-numeric id is refused with a reason; a valid one joins.
        assertEquals(listOf("555666777"), messaging.state.value.activeTelegramOnboarding!!.allowedUserIds)
        messaging.addTelegramAllowedUserId("not-numeric")
        assertNotNull(messaging.state.value.activeTelegramOnboarding!!.validationError)
        messaging.addTelegramAllowedUserId(" 987654321 ")
        messaging.addTelegramAllowedUserId("987654321")
        assertNull(messaging.state.value.activeTelegramOnboarding!!.validationError)
        assertEquals(listOf("555666777", "987654321"), messaging.state.value.activeTelegramOnboarding!!.allowedUserIds)
        messaging.removeTelegramAllowedUserId("555666777")
        messaging.addTelegramAllowedUserId("555666777")

        // Connect: the gateway can't serve it live, so it says to restart (Owner Decision 1).
        assertTrue(messaging.applyTelegramOnboarding())
        assertEquals(listOf("telegramOnboardingApply g1 default tg-onb-1 987654321,555666777"), fake.calls("telegramOnboardingApply"))
        assertNull(messaging.state.value.activeTelegramOnboarding)
        assertFalse(messaging.state.value.isTelegramSetupPresented)
        assertEquals("Configured @hermes_demo_bot. Restart the gateway manually to connect it.", messaging.state.value.notice)

        // A 410 while polling: expired, and the poll stops.
        fake.telegramExpiredOnPoll = true
        assertTrue(messaging.startTelegramOnboarding(null, pollIntervalMs = 10))
        assertEquals("telegramOnboardingStart g1 default auto", fake.calls("telegramOnboardingStart").last())
        settingsEventually("a 410 expires it") { messaging.state.value.activeTelegramOnboarding?.status?.status == "expired" }
        assertFalse(messaging.state.value.activeTelegramOnboarding!!.canApply)
        fake.telegramExpiredOnPoll = false

        // Past its expiry the gateway drops the pairing and answers 404: it says so instead of polling on.
        fake.telegramNotFoundOnPoll = true
        fake.telegramExpiresAt = "2020-01-01T00:00:00Z"
        messaging.startTelegramOnboarding(null, pollIntervalMs = 10)
        settingsEventually("an expired pairing stops") { messaging.state.value.activeTelegramOnboarding?.status?.status == "expired" }

        // Before its expiry a failed poll keeps waiting, with desktop's hint.
        fake.telegramExpiresAt = "2099-01-01T00:00:00Z"
        messaging.startTelegramOnboarding(null, pollIntervalMs = 10)
        settingsEventually("a failed poll shows the hint") {
            messaging.state.value.activeTelegramOnboarding?.status?.errorMessage?.startsWith("Still waiting for Telegram") == true
        }
        assertEquals("waiting", messaging.state.value.activeTelegramOnboarding!!.status.status)
        messaging.cancelTelegramOnboarding()
        assertEquals("telegramOnboardingCancel g1 default tg-onb-1", fake.calls("telegramOnboardingCancel").last())
        assertNull(messaging.state.value.activeTelegramOnboarding)
        assertFalse(messaging.state.value.isTelegramSetupPresented)
        val after = fake.calls("telegramOnboardingStatus").size
        delay(60)
        assertEquals("no polling after Cancel", after, fake.calls("telegramOnboardingStatus").size)
    }

    /** Cancel while the gateway is still starting: the late pairing is cancelled, and nothing reopens. */
    @Test
    fun aTelegramSetupCancelledWhileStartingIsCancelledOnTheGateway() = settingsPagesWithModel(directory) { fake, model ->
        val messaging = model.settings.messaging
        model.settings.selectScope(default)
        messaging.presentTelegramSetup()
        val gate = CompletableDeferred<Unit>()
        fake.writeGates.add(gate)
        val start = model.settings.launch { messaging.startTelegramOnboarding("Late", pollIntervalMs = 10) }
        settingsEventually("start in flight") { fake.calls("telegramOnboardingStart").size == 1 }
        assertTrue(messaging.state.value.telegramOnboardingBusy)
        messaging.launchCancelTelegramOnboarding()
        assertFalse("the sheet closes at once", messaging.state.value.isTelegramSetupPresented)
        assertTrue("nothing to cancel yet", fake.calls("telegramOnboardingCancel").isEmpty())

        gate.complete(Unit)
        start.join()
        assertEquals(listOf("telegramOnboardingCancel g1 default tg-onb-1"), fake.calls("telegramOnboardingCancel"))
        assertNull(messaging.state.value.activeTelegramOnboarding)
        assertFalse(messaging.state.value.isTelegramSetupPresented)
        assertFalse(messaging.state.value.telegramOnboardingBusy)
        delay(60)
        assertTrue("no poll for a cancelled setup", fake.calls("telegramOnboardingStatus").isEmpty())

        // Leaving the pane closes an open setup as its sheet goes.
        messaging.startTelegramOnboarding(null, pollIntervalMs = 10_000)
        assertTrue(messaging.state.value.isTelegramSetupPresented)
        model.settings.openPane(SettingsPaneId.Vault)
        assertFalse(messaging.state.value.isTelegramSetupPresented)
        settingsEventually("the pairing is cancelled") { fake.calls("telegramOnboardingCancel").size == 2 }
    }

    @Test
    fun pairingApproveLockoutRevokeAndClearAfterConfirmations() = settingsPagesWithModel(directory) { fake, model ->
        val messaging = model.settings.messaging
        model.settings.selectScope(default)
        messaging.load()

        val pending = messaging.state.value.pairing!!.value!!.pending
        assertEquals(2, pending.size)
        assertTrue(messaging.approve(pending.first { it.requestId == "req-1" }))
        assertEquals(listOf("pairingApprove g1 default telegram req-1"), fake.calls("pairingApprove"))
        assertEquals(1, messaging.state.value.pairing!!.value!!.pending.size)
        assertEquals("Approved alice on telegram.", messaging.state.value.notice)
        assertNull(messaging.state.value.pairingBusyKey)

        // A 429 lockout shows.
        fake.pairingLockout = "Too many pairing approval attempts (429)"
        assertFalse(messaging.approve(messaging.state.value.pairing!!.value!!.pending.first()))
        assertTrue(messaging.state.value.error!!.contains("429"))
        assertNull(messaging.state.value.pairingBusyKey)
        fake.pairingLockout = null

        // Revoke and Clear ask first (Owner Decision 2).
        val charlie = messaging.state.value.pairing!!.value!!.approved.first { it.userId == "777001" }
        messaging.requestRevoke(charlie)
        assertEquals(charlie, messaging.state.value.pendingRevokePairing)
        assertTrue(fake.calls("pairingRevoke").isEmpty())
        messaging.cancelRevoke()
        assertNull(messaging.state.value.pendingRevokePairing)
        assertTrue(messaging.confirmRevoke(charlie))
        assertEquals(listOf("pairingRevoke g1 default discord 777001"), fake.calls("pairingRevoke"))
        assertEquals("Revoked pairing for charlie on discord.", messaging.state.value.notice)

        messaging.requestClearPending()
        assertEquals("", messaging.state.value.pendingClearPendingPlatform)
        assertTrue(fake.calls("pairingClearPending").isEmpty())
        messaging.cancelClearPending()
        assertTrue(messaging.confirmClearPending(""))
        assertEquals(listOf("pairingClearPending g1 default all"), fake.calls("pairingClearPending"))
        assertEquals("Cleared 1 pending pairing request(s).", messaging.state.value.notice)
        assertEquals(0, messaging.state.value.pairing!!.value!!.pending.size)
        assertFalse(messaging.state.value.busy)
    }

    @Test
    fun aFailedPartShowsItsErrorAndTheOthersStillLoad() = settingsPagesWithModel(directory) { fake, model ->
        val messaging = model.settings.messaging
        model.settings.selectScope(default)
        fake.fail["messagingPlatformsList"] = HermesException.Unavailable("messaging route not found")
        fake.fail["messagingRelayLinks"] = HermesException.Unavailable("relay route not found")
        messaging.load()
        val state = messaging.state.value
        assertEquals("messaging route not found", state.platforms?.error)
        assertEquals("messaging route not found", state.error)
        assertEquals("relay route not found", state.relayLinks?.error)
        assertEquals(2, state.pairing?.value?.pending?.size)

        fake.fail.clear()
        messaging.load()
        assertEquals("a failed part reads again on the next load", 2, messaging.state.value.platforms?.value?.size)
        assertNull(messaging.state.value.error)
    }

    /** A read or write left behind by a scope switch never lands on the new scope; the switch drops drafts and polls. */
    @Test
    fun aScopeSwitchDropsDraftsPollsAndALateAnswer() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val messaging = settings.messaging
        settings.selectScope(default)
        messaging.load()
        messaging.setEdit("telegram", "TELEGRAM_BOT_TOKEN", "tg_secret_left_behind")
        messaging.setEdit("telegram", "TELEGRAM_PROXY_URL", "http://proxy.test")
        fake.relayPollStates["g1/default"] = ArrayDeque(List(200) { "pending" })
        messaging.startRelayLink("telegram", pollIntervalMs = 10)
        assertNotNull(messaging.state.value.activeRelayLink)

        // A write in flight on default.
        val gate = CompletableDeferred<Unit>()
        fake.writeGates.add(gate)
        val approve = settings.launch { messaging.approve(messaging.state.value.pairing!!.value!!.pending.first()) }
        settingsEventually("approve in flight") { fake.calls("pairingApprove").size == 1 }
        assertNotNull(messaging.state.value.pairingBusyKey)

        settings.selectScope(work)
        assertTrue("every edit goes with the scope", messaging.state.value.edits.isEmpty())
        assertNull(messaging.state.value.activeRelayLink)
        assertNull(messaging.state.value.pairingBusyKey)
        val polls = fake.calls("messagingRelayLinkState").size
        delay(60)
        assertEquals("the switch stops default's relay poll", polls, fake.calls("messagingRelayLinkState").size)

        messaging.load()
        gate.complete(Unit)
        approve.join()
        assertNull("default's answer is not shown on work", messaging.state.value.notice)
        assertNull(messaging.state.value.pairingBusyKey)
        assertEquals(2, messaging.state.value.pairing?.value?.pending?.size)

        // A read still in flight when the scope switches is dropped.
        val read = CompletableDeferred<Unit>()
        fake.messagingReadGate = read
        val stale = settings.launch { messaging.load(force = true) }
        settingsEventually("load in flight") { fake.calls("messagingPlatformsList g1 work").size == 2 }
        settings.selectScope(default)
        read.complete(Unit)
        stale.join()
        assertNull("work's late answer is not shown on default", messaging.state.value.platforms)
        fake.messagingReadGate = null

        // A scope no longer connected takes no write.
        settings.selectScope(ProfileScope("g1", "ghost"))
        assertFalse(messaging.confirmRevoke(SettingsPagesFakeGateway.seedPairing().approved.single()))
        assertEquals(SettingsController.WRITE_SCOPE_LOST, messaging.state.value.error)
        assertFalse(messaging.startTelegramOnboarding("x"))
        assertTrue(fake.calls("pairingRevoke").isEmpty())
        assertTrue(fake.calls("telegramOnboardingStart").isEmpty())
    }

    /**
     * `platforms.changed` / `pairing.changed` reach an open Messaging page, and each re-reads only
     * its part, keeping what the user is typing (`messaging/index.tsx:294-313`).
     */
    @Test
    fun liveChangeEventsRefreshOnlyTheirPartAndKeepDrafts() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val messaging = settings.messaging
        settings.selectScope(default)
        messaging.load()
        val follow = settings.launch { messaging.followChanges("g1") }
        delay(30)
        messaging.setEdit("telegram", "TELEGRAM_BOT_TOKEN", "tg_typing_secret")
        messaging.setEdit("telegram", "TELEGRAM_ALLOWED_USERS", "111111,999999")
        fun reads(from: Int) = fake.calls.drop(from).filter { it.startsWith("messaging") || it.startsWith("pairing") }

        val before = fake.calls.size
        fake.emitGateway("g1", "platforms.changed")
        settingsEventually("platforms re-read") { reads(before).isNotEmpty() }
        delay(30)
        assertEquals(listOf("messagingPlatformsList g1 default"), reads(before))
        assertEquals("tg_typing_secret", messaging.state.value.editedValue("telegram", "TELEGRAM_BOT_TOKEN"))
        assertEquals("111111,999999", messaging.state.value.editedValue("telegram", "TELEGRAM_ALLOWED_USERS"))

        val mid = fake.calls.size
        fake.emitGateway("g1", "pairing.changed")
        settingsEventually("pairing re-read") { reads(mid).isNotEmpty() }
        delay(30)
        assertEquals(listOf("pairingList g1 default"), reads(mid))

        // Another gateway's events, or none followed, read nothing.
        val last = fake.calls.size
        follow.cancel()
        fake.emitGateway("g1", "platforms.changed")
        fake.emitGateway("g1", "pairing.changed")
        delay(60)
        assertEquals(emptyList<String>(), reads(last))
        messaging.clearSecretDrafts()
        assertNull(messaging.state.value.editedValue("telegram", "TELEGRAM_BOT_TOKEN"))
    }
}
