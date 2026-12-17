package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.configFieldVisible
import tech.route.angelos.android.core.configGetNestedJson
import tech.route.angelos.android.core.configSections
import tech.route.angelos.android.core.configSetNestedJson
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
 * JVM port of `Batch8ConfigTests.swift`: the configuration editor's sparse saves, the toolset-wipe,
 * reset and import confirmations, scope race guards, curated sections, fallback rows, voice
 * visibility, and the external-browser URL check. Plus Android's export confirmation.
 */
class Batch8ConfigTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val twoProfiles = mapOf("g1" to listOf("default", "work"))

    @Test
    fun loadEditSparseDiffAndSaveConfig() = settingsWithModel(directory, profiles = twoProfiles) { fake, model ->
        val settings = model.settings
        settings.selectScope(ProfileScope("g1", "work"))
        settings.config.load()

        assertFalse(settings.config.state.value.hasUnsavedChanges)
        settings.config.updateField("approvals.mode", "\"manual\"")
        assertTrue(settings.config.state.value.hasUnsavedChanges)

        assertTrue(settings.config.save())
        assertFalse(settings.config.state.value.hasUnsavedChanges)

        val writes = fake.calls("configWrite g1 work ")
        assertEquals(1, writes.size)
        // Only the sparse diff, never unrelated fields like toolsets or timeout.
        assertFalse(writes[0].contains("timeout"))
        assertFalse(writes[0].contains("toolsets"))
        assertTrue(writes[0], writes[0].contains("\"mode\":\"manual\""))
    }

    @Test
    fun toolsetWipeRequiresConfirmationBeforeApplyingOrSaving() = settingsWithModel(directory) { fake, model ->
        val config = model.settings.config
        model.settings.selectScope(ProfileScope("g1", "default"))
        config.load()
        val draftBefore = config.state.value.draftJson

        config.updateField("toolsets", "[]")
        val pending = config.state.value.confirmation
        assertTrue(pending is SettingsConfirmation.WipeToolsets)
        // Draft and gateway untouched until confirmed.
        assertEquals(draftBefore, config.state.value.draftJson)
        assertTrue(fake.calls("configWrite").isEmpty())

        // Cancelling writes nothing.
        config.cancelConfirmation()
        assertNull(config.state.value.confirmation)
        assertTrue(fake.calls("configWrite").isEmpty())

        config.updateField("toolsets", "[]")
        config.confirm(config.state.value.confirmation!!)
        assertNull(config.state.value.confirmation)
        assertEquals(1, fake.calls("configWrite g1 default ").size)
        assertTrue(fake.calls("configWrite")[0].contains("\"toolsets\":[]"))
    }

    @Test
    fun scopeSwitchDiscardsStaleInFlightConfigRead() = settingsWithModel(
        directory,
        gateways = listOf(settingsTestGateway("g1"), settingsTestGateway("g2", isActive = false)),
    ) { fake, model ->
        val settings = model.settings
        fake.configReadDelayMs = 80
        settings.selectScope(ProfileScope("g1", "default"))

        val firstLoad = model.chat.onModel { settings.config.load() }
        delay(15)
        // Switch before the first read settles; its answer must not land on g2's state.
        fake.configReadDelayMs = 0
        fake.storedConfigs["g2/default"] = """{"approvals":{"mode":"off"}}"""
        settings.selectScope(ProfileScope("g2", "default"))
        settings.config.load()
        firstLoad.join()

        val json = settings.config.state.value.document?.value?.json.orEmpty()
        assertTrue("unexpected doc: $json", json.contains("\"mode\":\"off\""))
    }

    @Test
    fun resetToDefaultsAndImportRejectsInvalidJson() = settingsWithModel(directory) { fake, model ->
        val config = model.settings.config
        model.settings.selectScope(ProfileScope("g1", "default"))
        config.load()

        config.requestResetToDefaults()
        assertEquals(SettingsConfirmation.ResetToDefaults, config.state.value.confirmation)
        assertTrue("nothing is reset before the user confirms", fake.calls("configDefaults").isEmpty())
        config.confirm(SettingsConfirmation.ResetToDefaults)
        assertEquals(1, fake.calls("configDefaults g1").size)
        assertEquals(1, fake.calls("configWrite g1 default ").size)

        // Invalid JSON fails safely without touching the gateway.
        val before = fake.calls("configWrite").size
        config.importJson("[not a valid object]")
        assertNotNull(config.state.value.error)
        assertNull(config.state.value.confirmation)
        assertEquals(before, fake.calls("configWrite").size)
    }

    /** Owner Decision 2: an import overwrites the profile's settings, so it asks first. */
    @Test
    fun importAsksBeforeWritingAndTheConfirmedDialogWritesTheFile() = settingsWithModel(directory) { fake, model ->
        val config = model.settings.config
        model.settings.selectScope(ProfileScope("g1", "default"))
        config.load()

        config.importJson("""{"toolsets":[]}""")
        val wipe = config.state.value.confirmation as SettingsConfirmation.ImportConfig
        assertTrue(wipe.clearsToolsets)
        assertTrue(wipe.message.contains("toolset"))
        config.cancelConfirmation()
        assertTrue("a cancelled import writes nothing", fake.calls("configWrite").isEmpty())

        config.importJson("""{"approvals":{"mode":"off"},"_internal":1}""")
        val pending = config.state.value.confirmation as SettingsConfirmation.ImportConfig
        assertFalse(pending.clearsToolsets)
        assertTrue("nothing is written before the user confirms", fake.calls("configWrite").isEmpty())
        // The dialog clears the pending value as it closes, before the confirm runs.
        config.cancelConfirmation()
        config.confirm(pending)

        val writes = fake.calls("configWrite g1 default ")
        assertEquals(1, writes.size)
        assertFalse(writes[0].contains("_internal"))
        val draft = config.state.value.draftJson ?: "{}"
        assertEquals("the editor reloads the imported values", "\"off\"", configGetNestedJson(draft, "approvals.mode"))
        assertEquals("Imported configuration.", config.state.value.notice)
    }

    /** A failed reload after a reset must show the error with Retry, not a blank form that ignores edits. */
    @Test
    fun failedReloadAfterResetShowsTheErrorAndRetryRecovers() = settingsWithModel(directory) { fake, model ->
        val config = model.settings.config
        model.settings.selectScope(ProfileScope("g1", "default"))
        config.load()

        fake.fail["configRead"] = HermesException.Unavailable("gateway restarting")
        config.confirm(SettingsConfirmation.ResetToDefaults)
        assertEquals(1, fake.calls("configWrite g1 default ").size)
        assertNull("the view shows the error with Retry, not an empty form", config.state.value.document?.value)
        val error = config.state.value.error.orEmpty()
        assertTrue(error, error.contains("reset to defaults") && error.contains("gateway restarting"))

        fake.fail.remove("configRead")
        config.load()
        assertNull(config.state.value.error)
        config.updateField("approvals.mode", "\"manual\"")
        assertTrue("the editor takes edits again", config.state.value.hasUnsavedChanges)
    }

    /**
     * Writes never move to another scope: once the picked gateway drops, a save, a confirmed import
     * and a confirmed reset all fail instead of landing on the other connected gateway.
     */
    @Test
    fun writesRefuseAScopeThatIsNoLongerConnected() = settingsWithModel(
        directory,
        gateways = listOf(settingsTestGateway("g1"), settingsTestGateway("g2", isActive = false)),
    ) { fake, model ->
        val settings = model.settings
        settings.selectScope(ProfileScope("g1", "default"))
        settings.config.load()
        settings.config.updateField("approvals.mode", "\"manual\"")

        fake.dropConnection("g1")
        settingsEventually("g1 dropped") { !model.chat.isConnected("g1") }
        assertFalse(settings.config.save())
        settings.config.confirm(SettingsConfirmation.ImportConfig("""{"approvals":{"mode":"off"}}""", false))
        settings.config.confirm(SettingsConfirmation.ResetToDefaults)
        assertTrue(fake.calls.toString(), fake.calls("configWrite").isEmpty())
        assertTrue(fake.calls("configDefaults").isEmpty())
        assertEquals("the scope stays on the gateway the user picked", "g1", settings.scope?.gatewayId)
    }

    /** Desktop shows only its curated keys; the rest of the schema holds fields it edits elsewhere or never. */
    @Test
    fun sectionsShowOnlyDesktopCuratedFields() = settingsWithModel(directory, configure = { fake ->
        fun f(key: String, type: String, category: String) = SettingsFakeGateway.field(key, type, category)
        fake.storedConfigSchema = tech.route.angelos.android.core.ConfigSchema(
            fields = listOf(
                f("approvals.mode", "select", "security"),
                f("dashboard.basic_auth.password", "string", "display"),
                f("display.show_reasoning", "boolean", "display"),
                f("logging.level", "select", "general"),
                f("model", "string", "general"),
                f("telemetry.shared_metrics.enabled", "boolean", "security"),
                f("telemetry.shared_metrics.send", "boolean", "security"),
            ),
            categoryOrder = listOf("general", "display", "security"),
        )
    }) { _, model ->
        val config = model.settings.config
        model.settings.selectScope(ProfileScope("g1", "default"))
        config.load()

        assertEquals(listOf("display.show_reasoning"), config.visibleFields("chat").map { it.key })
        assertEquals(listOf("approvals.mode"), config.visibleFields("safety").map { it.key })
        assertEquals(emptyList<String>(), config.visibleFields("advanced").map { it.key })
    }

    /**
     * The sections are the core's one table ([configSections]): each shows the table's keys in its
     * order (a voice provider's own setting with its provider only), a field offers the table's
     * options when the schema lists none, and the free-input choices are the table's.
     */
    @Test
    fun sectionsReadTheCoresTable() = settingsWithModel(directory, configure = { fake ->
        fake.storedConfigSchema = tech.route.angelos.android.core.ConfigSchema(
            fields = configSections().flatMap { it.fields }.map { SettingsFakeGateway.field(it.key, "string", "general") },
            categoryOrder = listOf("general"),
        )
    }) { _, model ->
        val table = configSections()
        val fields = table.flatMap { it.fields }
        assertEquals(table.map { it.slug }, SettingsPaneId.configPanes.map { it.configSectionId })
        val config = model.settings.config
        model.settings.selectScope(ProfileScope("g1", "default"))
        config.load()

        val draft = checkNotNull(config.state.value.draftJson)
        for (section in table) {
            val shown = section.fields.map { it.key }.filter { configFieldVisible(it, draft) }
            assertEquals(section.slug, shown, config.visibleFields(section.slug).map { it.key })
        }
        assertEquals(106, fields.size)
        assertEquals(fields.filter { it.freeInput }.map { it.key }.toSet(), DesktopConfigSections.freeInputKeys)
        val mode = SettingsFakeGateway.field("approvals.mode", "select", "security")
        assertEquals(fields.first { it.key == "approvals.mode" }.options, DesktopConfigSections.enumOptions(mode, null, draft))
        assertFalse(fields.any { it.secret })
    }

    /** Legacy string entries become rows, a half-filled row is not saved, other routing keys ride along. */
    @Test
    fun fallbackRowsReadLegacyStringsAndSaveOnlyCompleteRows() {
        val raw = """["openrouter/anthropic/claude-sonnet-4.6",{"provider":"custom","model":"llama","base_url":"http://10.0.0.2:8080/v1"}]"""
        val rows = DesktopConfigSections.fallbackRows(raw)
        assertEquals(listOf("openrouter", "custom"), rows.map { it.provider })
        assertEquals(listOf("anthropic/claude-sonnet-4.6", "llama"), rows.map { it.model })

        val saved = DesktopConfigSections.fallbackValueJson(rows + FallbackModelRow(provider = "openai"))
        @Suppress("UNCHECKED_CAST")
        val items = SettingsJson.parse(saved) as List<Map<String, Any?>>
        assertEquals("the half-filled row stays out of the config", 2, items.size)
        assertEquals("http://10.0.0.2:8080/v1", items[1]["base_url"])
        assertTrue("slashes are not escaped", saved.contains("http://10.0.0.2"))

        // The draft's echo reads back as the same rows.
        val draft = configSetNestedJson("{}", "fallback_providers", saved)
        assertEquals(rows, DesktopConfigSections.fallbackRows(configGetNestedJson(draft, "fallback_providers")))
    }

    @Test
    fun voiceVisibilityAndOpenAITts1VoiceNarrowing() {
        val cfg = """{"tts":{"provider":"openai","openai":{"model":"tts-1","voice":"alloy"}},"stt":{"enabled":false,"provider":"local"}}"""
        assertFalse(DesktopConfigSections.voiceFieldVisible("tts.edge.voice", cfg))
        assertTrue(DesktopConfigSections.voiceFieldVisible("tts.openai.voice", cfg))
        assertFalse(DesktopConfigSections.voiceFieldVisible("stt.local.model", cfg))

        val voiceField = SettingsFakeGateway.field("tts.openai.voice", "select", "tts")
        val narrowed = DesktopConfigSections.enumOptions(voiceField, null, cfg).orEmpty()
        assertTrue(narrowed.contains("alloy"))
        assertFalse("tts-1 accepts 9 voices, not gpt-4o-mini-tts-only voices", narrowed.contains("marin"))
    }

    @Test
    fun externalBrowserUrlBlocksUnsafeSchemes() = settingsWithModel(directory) { _, model ->
        val opened = mutableListOf<String>()
        model.settings.browser = ExternalBrowser { opened += it; true }

        assertTrue(model.settings.openValidatedExternalUrl("https://portal.nousresearch.com/auth"))
        assertFalse(model.settings.openValidatedExternalUrl("javascript:alert(1)"))
        assertFalse(model.settings.openValidatedExternalUrl("file:///etc/passwd"))
        assertFalse(model.settings.openValidatedExternalUrl("intent://scan/#Intent;scheme=zxing;end"))
        assertEquals(listOf("https://portal.nousresearch.com/auth"), opened)
    }

    /** Android: the export leaves the app through the system picker, so it asks first, and cancelling writes no file. */
    @Test
    fun exportAsksFirstAndSavesThroughTheSystemPicker() = settingsWithModel(directory) { fake, model ->
        val config = model.settings.config
        fake.storedConfigs["g1/default"] = """{"approvals":{"mode":"off"},"_internal":1}"""
        val saved = mutableListOf<Pair<String, String>>()
        model.chat.fileSaver = FileSaver { data, name, type ->
            saved += name to String(data, Charsets.UTF_8)
            assertEquals("application/json", type)
            FileSaveOutcome.Saved("content://picked/$name")
        }
        model.settings.selectScope(ProfileScope("g1", "default"))
        config.load()

        config.requestExport()
        assertEquals(SettingsConfirmation.ExportConfig, config.state.value.confirmation)
        assertTrue("nothing is read for export before the user confirms", fake.calls("configRead g1 default false").isEmpty())
        config.cancelConfirmation()
        assertTrue(saved.isEmpty())

        config.requestExport()
        config.confirm(SettingsConfirmation.ExportConfig)
        assertEquals(1, fake.calls("configRead g1 default false").size)
        assertEquals(1, saved.size)
        assertEquals("hermes-config-default.json", saved[0].first)
        assertEquals("\"off\"", configGetNestedJson(saved[0].second, "approvals.mode"))
        assertFalse("export drops internal keys", saved[0].second.contains("_internal"))
        assertEquals("Exported configuration.", config.state.value.notice)

        // A picker the user backs out of saves nothing and reports nothing.
        model.chat.fileSaver = FileSaver { _, _, _ -> FileSaveOutcome.Cancelled }
        config.clearBannerForTest()
        config.confirm(SettingsConfirmation.ExportConfig)
        assertNull(config.state.value.notice)
        assertNull(config.state.value.error)
    }
}

private fun SettingsConfigController.clearBannerForTest() = discardChanges()
