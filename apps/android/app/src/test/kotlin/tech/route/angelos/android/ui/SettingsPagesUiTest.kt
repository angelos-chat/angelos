package tech.route.angelos.android.ui

import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.AuxiliaryModelsState
import tech.route.angelos.android.core.AuxiliaryTaskAssignment
import tech.route.angelos.android.core.CronJob
import tech.route.angelos.android.core.CronJobAction
import tech.route.angelos.android.core.CronJobCreateInput
import tech.route.angelos.android.core.CronManageJob
import tech.route.angelos.android.core.CronRun
import tech.route.angelos.android.core.DelegationBackendInfo
import tech.route.angelos.android.core.DelegationLiveStatus
import tech.route.angelos.android.core.DelegationModelMapSaveOutcome
import tech.route.angelos.android.core.DelegationModelRoute
import tech.route.angelos.android.core.DelegationProfileRoute
import tech.route.angelos.android.core.DelegationProfileRoutesSaveOutcome
import tech.route.angelos.android.core.DelegationRoutingState
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.GatewayListener
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MoaConfig
import tech.route.angelos.android.core.MoaModelSlot
import tech.route.angelos.android.core.MoaPreset
import tech.route.angelos.android.core.ModelAssignmentRequest
import tech.route.angelos.android.core.ModelInfo
import tech.route.angelos.android.core.ModelSetOutcome
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.ProfileDeleteOutcome
import tech.route.angelos.android.core.ProfileListEntry
import tech.route.angelos.android.core.ProfileSoulDocument
import tech.route.angelos.android.core.SettingsModelCapabilities
import tech.route.angelos.android.core.SettingsModelOptions
import tech.route.angelos.android.core.SettingsModelProvider
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SettingsPageId
import tech.route.angelos.android.core.WebhookCreateOutcome
import tech.route.angelos.android.core.WebhookCreateRequest
import tech.route.angelos.android.core.WebhookEnableOutcome
import tech.route.angelos.android.core.WebhookRoute
import tech.route.angelos.android.core.WebhooksState
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.SettingsHome
import tech.route.angelos.android.model.SettingsPage
import tech.route.angelos.android.platform.SecureWindows
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * The Settings pages built from the iOS panes in S2: each has its row on the main page, the row
 * opens it, and it is under `FLAG_SECURE` exactly when the core says it holds secrets. Then each
 * page's own flow, against an in-memory gateway.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w1000dp-h700dp")
class SettingsPagesUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private fun text(id: Int) = compose.activity.getString(id)

    private fun activitySecure(): Boolean = SecureWindows.isSecure(compose.activity.window)

    private fun show(model: AppModel) {
        compose.runOnUiThread {
            val activity = compose.activity
            activity.setContentView(ComposeView(activity).apply { setContent { AngelosTheme { AngelosApp(model) } } })
        }
        compose.waitUntil(10_000) {
            compose.onAllNodesWithText(text(R.string.destination_settings)).fetchSemanticsNodes().isNotEmpty()
        }
        compose.waitUntil(10_000) { compose.runOnIdle { model.stateFor("g1") == ConnectionState.Connected && model.chat.profiles("g1").isNotEmpty() } }
        compose.onNode(hasText(text(R.string.destination_settings)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(SETTINGS_MAIN_PAGE_TAG).fetchSemanticsNodes().isNotEmpty() }
    }

    private fun openRow(page: SettingsPage) {
        compose.onNodeWithTag(settingsRowTag(page)).performScrollTo().performClick()
        compose.waitForIdle()
    }

    private fun waitForTag(tag: String) =
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty() }

    private fun waitForText(value: String) =
        compose.waitUntil(5_000) { compose.onAllNodesWithText(value).fetchSemanticsNodes().isNotEmpty() }

    /** The pages built in S2: rows of the core's tree now, each opening its own page. */
    private val built = listOf(
        SettingsPage.Models, SettingsPage.Profiles, SettingsPage.Delegation, SettingsPage.ScheduledJobs, SettingsPage.Webhooks,
    )

    @Test
    fun theNewPagesHaveRowsThatOpenThemUnderFlagSecureWhereTheCoreSays() = withUiModel { _, model ->
        show(model)
        val rows = SettingsHome.groups.flatMap { group -> group.pages.map { it.id } }
        for (page in built) {
            assertTrue("$page has a row", page.id in rows)
            openRow(page)
            assertEquals(page, model.settings.shell.value.page)
            compose.onNodeWithTag(SETTINGS_SUB_PAGE_TAG).assertIsDisplayed()
            assertEquals("$page and FLAG_SECURE", page.holdsSecrets, activitySecure())
            openRow(SettingsPage.General)
            assertFalse(activitySecure())
        }
        assertTrue(SettingsPage.Webhooks.holdsSecrets)
        assertTrue(SettingsPage.Delegation.holdsSecrets)
        assertTrue(SettingsPageId.WEBHOOKS in rows)
    }

    @Test
    fun modelsPickerAssignsTheMainModelAndAnExpensiveOneAsksFirst() = withUiModel { fake, model ->
        show(model)
        openRow(SettingsPage.Models)
        waitForTag("settings-models-main")
        compose.onNodeWithText("claude-sonnet-4").assertIsDisplayed()
        assertFalse("Models holds no secret", activitySecure())

        compose.onNodeWithTag("settings-models-main").performClick()
        waitForTag(MODEL_PICKER_TAG)
        compose.onNodeWithTag("settings-model-picker-provider").performClick()
        compose.onNode(hasText("OpenAI") and hasClickAction()).performClick()
        compose.onNodeWithTag("settings-model-option-gpt-5-pro").performScrollTo().performClick()
        compose.onNodeWithTag("settings-form-confirm").performScrollTo().performClick()
        waitForTag("settings-models-expensive")
        assertEquals(listOf("openai/gpt-5-pro confirm=false"), fake.modelSets)
        compose.onNodeWithText(text(R.string.model_switch_confirm)).performClick()
        compose.waitUntil(5_000) { fake.modelSets.size == 2 }
        assertEquals("openai/gpt-5-pro confirm=true", fake.modelSets.last())
        waitForText("gpt-5-pro")

        // Resetting the auxiliary tasks asks first.
        compose.onNodeWithTag("settings-models-reset-aux").performScrollTo().performClick()
        waitForText(text(R.string.settings_models_reset_message))
        assertEquals(2, fake.modelSets.size)
        compose.onNode(hasText(text(R.string.settings_models_reset)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { fake.modelSets.lastOrNull() == "/ confirm=false __reset__" }
    }

    @Test
    fun profilesOpenOneAskBeforeDroppingItsEditsAndDeleteAfterAConfirmation() = withUiModel { fake, model ->
        show(model)
        openRow(SettingsPage.Profiles)
        waitForTag(settingsItemTag("work"))
        compose.onNodeWithTag("settings-scope-picker").assertIsDisplayed()
        compose.onNodeWithTag(settingsItemTag("work")).performClick()
        waitForTag(SETTINGS_DETAIL_TAG)
        compose.waitUntil(5_000) { compose.runOnIdle { model.settings.profiles.state.value.soulDraft == "You are work." } }
        compose.onNodeWithText("hermes -p work").performScrollTo().assertIsDisplayed()

        // An edit not saved: opening another profile asks first.
        compose.onNodeWithTag("settings-profile-description").performScrollTo().performTextInput(" now")
        compose.onNodeWithTag("settings-detail-back").performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithTag(settingsItemTag("default")).performClick()
        waitForText(text(R.string.settings_profiles_discard_open))
        compose.onNodeWithText(text(R.string.chat_cancel)).performClick()
        compose.waitForIdle()
        assertNull(model.settings.shell.value.detail)

        // Delete asks first.
        compose.onNodeWithTag(settingsItemTag("work")).performClick()
        waitForTag("settings-profile-delete")
        compose.onNodeWithTag("settings-profile-delete").performScrollTo().performClick()
        waitForText(text(R.string.settings_profiles_delete_message))
        assertTrue(fake.deletedProfiles.isEmpty())
        compose.onNode(hasText(text(R.string.settings_profiles_delete_confirm)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { fake.deletedProfiles == listOf("work") }
        compose.waitUntil(5_000) { compose.runOnIdle { model.settings.shell.value.detail == null } }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(settingsItemTag("work")).fetchSemanticsNodes().isEmpty() }
    }

    @Test
    fun scheduledJobsOpenAJobRunItPauseItAndDeleteAfterAConfirmation() = withUiModel { fake, model ->
        show(model)
        openRow(SettingsPage.ScheduledJobs)
        waitForTag(settingsItemTag("j1"))
        compose.onNodeWithTag(settingsItemTag("j1")).performClick()
        waitForTag(SETTINGS_DETAIL_TAG)
        waitForTag("settings-cron-run-r1")

        compose.onNodeWithTag("settings-cron-run-now").performScrollTo().performClick()
        compose.waitUntil(5_000) { fake.cronActions == listOf("j1 RUN_NOW") }
        compose.onNodeWithTag("settings-cron-pause").performScrollTo().performClick()
        compose.waitUntil(5_000) { fake.cronActions.lastOrNull() == "j1 PAUSE" }

        compose.onNodeWithTag("settings-cron-delete").performScrollTo().performClick()
        waitForText(text(R.string.settings_cron_delete_message))
        assertTrue(fake.cronActions.none { it.endsWith("DELETE") })
        compose.onNode(hasText(text(R.string.settings_cron_delete_confirm)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { fake.cronActions.lastOrNull() == "j1 DELETE" }
        compose.waitUntil(5_000) { compose.runOnIdle { model.settings.shell.value.detail == null } }
        waitForText(text(R.string.settings_cron_empty))
    }

    @Test
    fun aNewJobIsCheckedBeforeItIsSent() = withUiModel { fake, model ->
        show(model)
        openRow(SettingsPage.ScheduledJobs)
        waitForTag("settings-cron-new")
        compose.onNodeWithTag("settings-cron-new").performScrollTo().performClick()
        waitForTag(CRON_EDITOR_TAG)
        compose.onNodeWithTag("settings-cron-prompt").performTextInput("Summarise the news")
        compose.onNodeWithTag("settings-form-confirm").performScrollTo().performClick()
        compose.waitUntil(5_000) { fake.cronCreated == listOf("Summarise the news") }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag(CRON_EDITOR_TAG).fetchSemanticsNodes().isEmpty() }
    }

    @Test
    fun delegationRouteEditorIsSecureAndProfileRoutesWaitForSave() = withUiModel { fake, model ->
        show(model)
        openRow(SettingsPage.Delegation)
        waitForTag(settingsItemTag("route-fast-worker"))
        compose.onNodeWithText("openrouter · gpt-mini", substring = true).assertIsDisplayed()

        // The route editor takes a key: its window is FLAG_SECURE, and Cancel drops what was typed.
        compose.onNodeWithTag(settingsItemTag("route-fast-worker")).performClick()
        waitForTag(DELEGATION_ROUTE_EDITOR_TAG)
        compose.onNodeWithTag(SECRET_FIELD_TAG).performTextInput("sk-typed-key")
        assertTrue(activitySecure())
        compose.onNodeWithText(text(R.string.chat_cancel)).performScrollTo().performClick()
        compose.waitForIdle()
        assertNull(model.settings.delegation.state.value.editingRoute)
        assertTrue(fake.savedRouteMaps.isEmpty())

        // Removing a profile route asks first; the change waits for Save.
        compose.onNodeWithContentDescription("${text(R.string.settings_delegation_remove)} researcher").performScrollTo().performClick()
        waitForText(text(R.string.settings_delegation_remove_profile_message))
        compose.onNode(hasText(text(R.string.settings_delegation_remove)) and hasClickAction()).performClick()
        compose.waitForIdle()
        assertTrue(compose.onAllNodesWithTag(settingsItemTag("profile-researcher")).fetchSemanticsNodes().isEmpty())
        assertTrue(fake.savedProfileRoutes.isEmpty())
        compose.onNodeWithTag("settings-delegation-save-profiles").performScrollTo().performClick()
        compose.waitUntil(5_000) { fake.savedProfileRoutes == listOf(emptyList<String>()) }
    }

    @Test
    fun webhooksListOpenARouteCreateOneAndShowItsSecretOnce() = withUiModel { fake, model ->
        fake.routes += route("github-ci", description = "CI pushes")
        show(model)
        openRow(SettingsPage.Webhooks)
        waitForTag(settingsItemTag("github-ci"))
        compose.onNodeWithText("CI pushes").assertIsDisplayed()

        // A route opens over the list, and its back row returns to it.
        compose.onNodeWithTag(settingsItemTag("github-ci")).performClick()
        waitForTag(SETTINGS_DETAIL_TAG)
        assertEquals("github-ci", model.settings.shell.value.detail)
        compose.onNodeWithText("https://gw.test/webhooks/github-ci").assertIsDisplayed()
        compose.onNodeWithTag("settings-webhook-enabled").assertIsOn()
        compose.onNodeWithTag("settings-detail-back").performClick()
        compose.waitForIdle()
        assertNull(model.settings.shell.value.detail)

        // New webhook: a form, then the signing secret in a FLAG_SECURE dialog that only Done closes.
        compose.onNodeWithTag("settings-webhooks-new").performScrollTo().performClick()
        waitForTag(WEBHOOK_FORM_TAG)
        compose.onNodeWithTag("settings-webhook-form-name").performTextInput("deploys")
        compose.onNodeWithTag("settings-webhook-form-prompt").performTextInput("Summarise the deploy")
        compose.onNodeWithTag("settings-form-confirm").performScrollTo().performClick()
        compose.waitUntil(5_000) { fake.created.isNotEmpty() }
        compose.waitUntil(5_000) { compose.runOnIdle { model.settings.webhooks.state.value.createdSecret != null } }
        waitForTag(WEBHOOK_SECRET_TAG)
        compose.onNodeWithText("whsec_ui_secret_42").assertIsDisplayed()
        assertTrue(activitySecure())
        assertEquals(listOf("deploys"), fake.created)
        compose.onNodeWithText(text(R.string.action_done)).performClick()
        compose.waitForIdle()
        assertNull(model.settings.webhooks.state.value.createdSecret)
        assertTrue(compose.onAllNodesWithText("whsec_ui_secret_42").fetchSemanticsNodes().isEmpty())
    }

    @Test
    fun deletingAWebhookAsksFirst() = withUiModel { fake, model ->
        fake.routes += route("old-hook")
        show(model)
        openRow(SettingsPage.Webhooks)
        waitForTag(settingsItemTag("old-hook"))
        compose.onNodeWithTag(settingsItemTag("old-hook")).performClick()
        waitForTag("settings-webhook-delete")
        compose.onNodeWithTag("settings-webhook-delete").performScrollTo().performClick()
        waitForText(text(R.string.settings_webhooks_delete_message))
        assertTrue("nothing is deleted before the confirmation", fake.deleted.isEmpty())
        compose.onNodeWithText(text(R.string.chat_cancel)).performClick()
        compose.waitForIdle()
        assertTrue(fake.deleted.isEmpty())

        compose.onNodeWithTag("settings-webhook-delete").performScrollTo().performClick()
        waitForText(text(R.string.settings_webhooks_delete_confirm))
        compose.onNode(hasText(text(R.string.settings_webhooks_delete_confirm)) and hasClickAction()).performClick()
        compose.waitUntil(5_000) { fake.deleted == listOf("old-hook") }
        compose.waitUntil(5_000) { compose.runOnIdle { model.settings.shell.value.detail == null } }
        waitForText(text(R.string.settings_webhooks_empty))
    }

    /** On a phone the top bar's arrow closes an open item before it leaves the page. */
    @Test
    @Config(qualifiers = "w400dp-h800dp")
    fun onAPhoneBackClosesTheOpenRouteThenThePage() = withUiModel { fake, model ->
        fake.routes += route("ci")
        show(model)
        openRow(SettingsPage.Webhooks)
        waitForTag(settingsItemTag("ci"))
        compose.onNodeWithTag(settingsItemTag("ci")).performClick()
        waitForTag(SETTINGS_DETAIL_TAG)
        assertTrue("a phone needs no back row: the top bar has the arrow", compose.onAllNodesWithTag("settings-detail-back").fetchSemanticsNodes().isEmpty())
        compose.onNodeWithTag(BACK_TO_SETTINGS_TAG).performClick()
        compose.waitForIdle()
        assertNull(model.settings.shell.value.detail)
        assertTrue(model.settings.shell.value.pageOpen)
        compose.onNodeWithTag(settingsItemTag("ci")).assertIsDisplayed()
        compose.onNodeWithTag(BACK_TO_SETTINGS_TAG).performClick()
        compose.waitForIdle()
        assertFalse(model.settings.shell.value.pageOpen)
    }

    private fun route(name: String, description: String = "") = WebhookRoute(
        name = name, description = description, events = emptyList(), deliver = "log", deliverOnly = false,
        prompt = "Summarise it", skills = emptyList(), enabled = true, url = "https://gw.test/webhooks/$name",
    )

    private fun uiGateway(id: String, name: String, isActive: Boolean) = GatewayConfig(
        id = id, name = name, endpoint = "ws://127.0.0.1:1/api/ws", authToken = null, operatorName = "Ana",
        isActive = isActive, mode = "remote", sshHost = null, sshUser = null, sshPort = null, sshKeyPath = null,
        sshKeyId = null, sshRemotePort = null, credentialKind = "session_token", runsOnThisMac = false,
        hasAuthToken = false, tokenUnreadableReason = null, pinnedCaPem = null,
    )

    private fun withUiModel(block: (PagesUiFakeGateway, AppModel) -> Unit) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            manager.addGateway(uiGateway("g1", "Home", isActive = true))
            HermesClient(manager).use { core ->
                val gateway = PagesUiFakeGateway(core)
                val model = AppModel(manager, gateway, hostResolver = { emptyArray() })
                try {
                    block(gateway, model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    /** The routes the S2 pages read, in memory. */
    class PagesUiFakeGateway(delegate: HermesClientInterface) : HermesClientInterface by delegate {
        private lateinit var listener: GatewayListener

        override fun setListener(listener: GatewayListener) {
            this.listener = listener
        }

        override suspend fun connect(gatewayId: String) {
            listener.onConnectionState(gatewayId, ConnectionStatus.Connected)
        }

        override suspend fun sidebar(gatewayId: String, limitPerProfile: UInt): List<ProfileSessions> =
            listOf(ProfileSessions(ProfileSummary("default", null, true, null, null), emptyList(), null))

        // Webhooks

        val routes = mutableListOf<WebhookRoute>()
        val created = mutableListOf<String>()
        val deleted = mutableListOf<String>()

        override suspend fun webhooksList(gatewayId: String, profile: String?) = WebhooksState(true, routes.toList())

        override suspend fun webhooksEnable(gatewayId: String, profile: String?) = WebhookEnableOutcome(true, true, true, false)

        override suspend fun webhookCreate(gatewayId: String, profile: String?, request: WebhookCreateRequest): WebhookCreateOutcome {
            created += request.name
            val route = WebhookRoute(
                request.name, request.description, request.events, request.deliver, request.deliverOnly, request.prompt,
                request.skills, true, "https://gw.test/webhooks/${request.name}",
            )
            routes += route
            return WebhookCreateOutcome(route, "whsec_ui_secret_42")
        }

        override suspend fun webhookDelete(gatewayId: String, name: String, profile: String?) {
            deleted += name
            routes.removeAll { it.name == name }
        }

        // Scheduled jobs

        val cronList = mutableListOf(cronJob("j1", "Morning digest"))
        val cronActions = mutableListOf<String>()
        val cronCreated = mutableListOf<String>()

        private fun cronJob(id: String, title: String) = CronManageJob(
            id = id, name = title, title = title, prompt = "Summarise the news", script = null, noAgent = false,
            scheduleExpr = "0 9 * * *", scheduleDisplay = "Every day at 09:00", deliver = "local", failureDeliver = null, model = null,
            provider = null, baseUrl = null, timezone = null, catchUp = null, repeat = null, enabled = true, state = "scheduled",
            nextRunAt = "2026-12-12T09:00:00+00:00", lastRunAt = null, lastStatus = null, lastError = null, lastCancelReason = null,
            latestExecution = null, liveExecution = null, profile = "default",
        )

        override suspend fun cronManageJobs(gatewayId: String, profile: String?) = cronList.toList()

        override suspend fun cronDeliveryTargets(gatewayId: String, profile: String?) = emptyList<tech.route.angelos.android.core.CronDeliveryTarget>()

        override suspend fun cronBlueprints(gatewayId: String, profile: String?) = emptyList<tech.route.angelos.android.core.CronBlueprint>()

        override suspend fun cronJobRuns(gatewayId: String, profile: String, jobId: String, limit: UInt) =
            listOf(CronRun("r1", null, "Morning run", "All good", "ok", 1_765_000_000.0))

        override suspend fun cronJobs(gatewayId: String, profile: String) = emptyList<CronJob>()

        override suspend fun cronJobAction(gatewayId: String, profile: String, jobId: String, action: CronJobAction): CronJob? {
            cronActions += "$jobId $action"
            when (action) {
                CronJobAction.PAUSE -> cronList.replaceAll { if (it.id == jobId) it.copy(enabled = false, state = "paused") else it }
                CronJobAction.RESUME -> cronList.replaceAll { if (it.id == jobId) it.copy(enabled = true, state = "scheduled") else it }
                CronJobAction.DELETE -> cronList.removeAll { it.id == jobId }
                CronJobAction.RUN_NOW -> Unit
            }
            return null
        }

        override suspend fun cronJobCreate(gatewayId: String, profile: String?, input: CronJobCreateInput): CronManageJob {
            cronCreated += input.prompt
            return cronJob("j${cronList.size + 2}", input.prompt).also { cronList += it }
        }

        // Profiles

        val profileList = mutableListOf(profile("default", true), profile("work", false))
        val deletedProfiles = mutableListOf<String>()

        private fun profile(name: String, isDefault: Boolean) = ProfileListEntry(
            name = name, path = "/h/.hermes/profiles/$name", isDefault = isDefault, hasEnv = false, skillCount = 2u,
            gatewayRunning = false, description = if (isDefault) "" else "Work agent", descriptionAuto = false, displayName = "",
            botTitle = name, hasAlias = true,
        )

        override suspend fun profilesListRest(gatewayId: String) = profileList.toList()

        override suspend fun profileSoulGet(gatewayId: String, name: String) = ProfileSoulDocument("You are $name.", true)

        override suspend fun profileSetupCommand(gatewayId: String, name: String) = "hermes -p $name"

        override suspend fun deleteProfile(gatewayId: String, name: String): ProfileDeleteOutcome {
            deletedProfiles += name
            profileList.removeAll { it.name == name }
            return ProfileDeleteOutcome(false, false, null)
        }

        // Models

        var main = "anthropic" to "claude-sonnet-4"
        val modelSets = mutableListOf<String>()

        override suspend fun settingsModelInfo(gatewayId: String, profile: String?) =
            ModelInfo(main.second, main.first, 200_000u, 0u, 200_000u, SettingsModelCapabilities(supportsTools = true))

        override suspend fun settingsModelOptions(
            gatewayId: String,
            profile: String?,
            refresh: Boolean,
            includeUnconfigured: Boolean,
            explicitOnly: Boolean,
        ) = SettingsModelOptions(
            providers = listOf(
                SettingsModelProvider("anthropic", "Anthropic", listOf("claude-sonnet-4"), true, capabilities = emptyMap(), modelsMeta = emptyMap()),
                SettingsModelProvider("openai", "OpenAI", listOf("gpt-5", "gpt-5-pro"), false, capabilities = emptyMap(), modelsMeta = emptyMap()),
            ),
        )

        override suspend fun modelAuxiliary(gatewayId: String, profile: String?) = AuxiliaryModelsState(
            listOf(AuxiliaryTaskAssignment("vision", "auto", "", "", localEndpoint = false, label = "Vision")),
            main.first,
            main.second,
        )

        override suspend fun modelMoa(gatewayId: String, profile: String?) = MoaConfig(
            "default", "",
            listOf(MoaPreset("default", listOf(MoaModelSlot("anthropic", "claude-sonnet-4")), MoaModelSlot("openai", "gpt-5"), degradedReferencePolicy = "skip", enabled = true)),
        )

        override suspend fun settingsModelSet(gatewayId: String, request: ModelAssignmentRequest): ModelSetOutcome {
            modelSets += "${request.provider}/${request.model} confirm=${request.confirmExpensiveModel}" + if (request.task == "__reset__") " __reset__" else ""
            val ask = request.model == "gpt-5-pro" && !request.confirmExpensiveModel
            if (request.scope == "main" && !ask) main = request.provider to request.model
            return ModelSetOutcome(
                ok = !ask, confirmRequired = ask, confirmMessage = if (ask) "gpt-5-pro is expensive." else null, scope = request.scope,
                provider = request.provider, model = request.model, baseUrl = "", notice = null, reset = request.task == "__reset__",
                staleAux = emptyList(),
            )
        }

        // Delegation

        var routing = DelegationRoutingState(
            configured = "builtin", blockedReason = null,
            backends = listOf(DelegationBackendInfo("builtin", "Built-in", "Runs subagents in the gateway.", true, null, true, emptyList())),
            modelOptions = listOf(
                DelegationModelRoute(
                    "fast-worker", null, "Quick jobs", "openrouter", "gpt-mini", null, null, null, null, null, "sk-••••99", null, null,
                ),
            ),
            modelDefault = "fast-worker",
            profileRoutes = listOf(DelegationProfileRoute("researcher", "Reads papers")),
            profileDefault = null,
            profiles = listOf("researcher", "reviewer"),
        )
        val savedRouteMaps = mutableListOf<List<String>>()
        val savedProfileRoutes = mutableListOf<List<String>>()

        override suspend fun delegationRouting(gatewayId: String, profile: String?) = routing

        override suspend fun delegationStatus(gatewayId: String, profile: String?) = DelegationLiveStatus(false, 2u, 3u, emptyList())

        override suspend fun delegationSaveModelMap(
            gatewayId: String,
            profile: String?,
            options: List<DelegationModelRoute>,
            defaultRoute: String?,
        ): DelegationModelMapSaveOutcome {
            savedRouteMaps += options.map { it.name }
            routing = routing.copy(modelOptions = options, modelDefault = defaultRoute)
            return DelegationModelMapSaveOutcome(options, defaultRoute)
        }

        override suspend fun delegationSaveProfileRoutes(
            gatewayId: String,
            profile: String?,
            routes: List<DelegationProfileRoute>,
            defaultProfile: String?,
        ): DelegationProfileRoutesSaveOutcome {
            savedProfileRoutes += routes.map { it.name }
            routing = routing.copy(profileRoutes = routes, profileDefault = defaultProfile)
            return DelegationProfileRoutesSaveOutcome(routes, defaultProfile)
        }

        override suspend fun webhookSetEnabled(gatewayId: String, name: String, enabled: Boolean, profile: String?) {
            val index = routes.indexOfFirst { it.name == name }
            if (index >= 0) routes[index] = routes[index].copy(enabled = enabled)
        }
    }
}
