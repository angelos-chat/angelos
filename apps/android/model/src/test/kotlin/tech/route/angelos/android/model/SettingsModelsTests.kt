package tech.route.angelos.android.model

import tech.route.angelos.android.core.AuxReasoningUpdate
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MoaModelSlot
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** Settings ▸ Models: the models cases of `Batch8ModelsProvidersTests.swift`, and its scope guards. */
class SettingsModelsTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val default = ProfileScope("g1", "default")
    private val work = ProfileScope("g1", "work")

    @Test
    fun anExpensiveModelAsksFirstThenStalePinsShowAndAResetAsksFirst() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val models = settings.models
        settings.openPane(SettingsPaneId.Models)
        assertEquals(SettingsPage.Models, settings.shell.value.page)
        settings.selectScope(default)
        models.load()
        assertEquals("claude-sonnet-4", models.state.value.info?.value?.model)
        assertEquals(3, models.state.value.options?.value?.providers?.size)

        assertTrue(models.assignAuxiliary("vision", "anthropic", "claude-sonnet-4", AuxReasoningUpdate.Set("high")))
        assertEquals("high", models.state.value.auxiliary?.value?.tasks?.single { it.task == "vision" }?.reasoningEffort)

        // A model the gateway marks expensive waits for a yes; nothing changes before it.
        assertFalse(models.assignMain("openai", "gpt-5-pro"))
        val pending = models.state.value.expensiveConfirmation!!
        assertEquals("gpt-5-pro", pending.request.model)
        assertEquals("claude-sonnet-4", models.state.value.info?.value?.model)
        models.cancelExpensive() // the dialog clears it as it closes
        assertTrue(models.confirmExpensive(pending))
        assertEquals(true, fake.modelSetRequests.last().confirmExpensiveModel)
        assertEquals("gpt-5-pro", models.state.value.info?.value?.model)
        assertEquals(listOf("vision"), models.state.value.staleAuxNotice.map { it.task })

        models.requestResetAllAuxiliary()
        assertTrue(models.state.value.resetAuxConfirmation)
        assertTrue(fake.calls("settingsModelSet").none { it.contains("__reset__") })
        models.cancelResetAllAuxiliary()
        assertTrue(models.confirmResetAllAuxiliary())
        assertTrue(models.state.value.staleAuxNotice.isEmpty())
        assertTrue(models.state.value.auxiliary?.value?.tasks.orEmpty().all { isAutomaticModelProvider(it.provider) })
        assertEquals("Auxiliary overrides cleared.", models.state.value.notice)
    }

    @Test
    fun aUserDefinedProvidersEndpointGoesWithItsAssignment() = settingsPagesWithModel(directory) { fake, model ->
        val models = model.settings.models
        model.settings.selectScope(default)
        models.load()
        assertTrue(models.assignAuxiliary("vision", "custom:vllm-box", "qwen3-32b"))
        assertEquals("http://127.0.0.1:8000/v1", fake.modelSetRequests.last().baseUrl)
        assertTrue(models.assignMain("custom:vllm-box", "qwen3-32b"))
        assertEquals("http://127.0.0.1:8000/v1", fake.modelSetRequests.last().baseUrl)
        models.assignAuxiliary("compression", "openai", "gpt-5-mini")
        assertEquals("", fake.modelSetRequests.last().baseUrl)
    }

    @Test
    fun moaIsADraftCheckedBeforeSavingAndStaleSlotIndexesDoNothing() = settingsPagesWithModel(directory) { fake, model ->
        val models = model.settings.models
        model.settings.selectScope(default)
        models.load()
        assertTrue(models.state.value.canSaveMoa)
        assertFalse(models.state.value.moaDirty)

        models.updateMoaReference(0) { it.copy(model = "") }
        assertTrue(models.state.value.moaDirty)
        assertFalse(models.state.value.canSaveMoa)
        assertFalse(models.saveMoaDraft())
        assertNotNull(models.state.value.error)
        assertTrue(fake.calls("modelMoaSave").isEmpty())

        // A reload keeps the unsaved draft.
        models.load(force = true)
        assertEquals("", models.moaReference(0)?.model)

        models.removeMoaReference(0)
        assertNull(models.moaReference(0))
        models.updateMoaReference(0) { it.copy(model = "late commit") }
        models.removeMoaReference(5)
        assertEquals(0, models.state.value.moaDraft?.presets?.first()?.referenceModels?.size)
        models.addMoaReference(MoaModelSlot("openai", "gpt-5"))
        models.updateMoaAggregator { it.copy(model = "gpt-5-mini") }
        assertTrue(models.saveMoaDraft())
        assertEquals(listOf("modelMoaSave g1 default"), fake.calls("modelMoaSave"))
        assertEquals("", models.state.value.moa?.value?.activePreset)
        assertFalse(models.state.value.moaDirty)

        models.updateMoaReference(0) { it.copy(enabled = false) }
        models.discardMoaDraft()
        assertEquals(true, models.moaReference(0)?.enabled)
    }

    @Test
    fun thePickerSetsItsTargetAndDropsAPickMadeForAnotherScope() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val models = settings.models
        settings.selectScope(default)
        models.load()

        models.openPicker(ModelPickTarget.MoaReference(1), "", "")
        models.applyPick(models.state.value.picking!!, " openai ", " gpt-5 ")
        assertNull(models.state.value.picking)
        assertEquals(MoaModelSlot("openai", "gpt-5"), models.moaReference(1))
        models.openPicker(ModelPickTarget.MoaAggregator, "openai", "gpt-5")
        models.applyPick(models.state.value.picking!!, "anthropic", "claude-opus-4")
        assertEquals("claude-opus-4", models.state.value.moaDraft?.presets?.first()?.aggregator?.model)

        models.openPicker(ModelPickTarget.Auxiliary("vision", "Vision"), "", "")
        models.applyPick(models.state.value.picking!!, "auto", "", AuxReasoningUpdate.Clear)
        assertEquals("settingsModelSet g1 default auxiliary vision auto/ confirm=false", fake.calls("settingsModelSet").last())

        // Opened on default, answered after a switch to work: nothing is sent.
        models.openPicker(ModelPickTarget.Main, "anthropic", "claude-sonnet-4")
        val stale = models.state.value.picking!!
        settings.selectScope(work)
        assertNull("the switch closes the picker", models.state.value.picking)
        val sets = fake.calls("settingsModelSet").size
        models.applyPick(stale, "openai", "gpt-5")
        assertEquals(sets, fake.calls("settingsModelSet").size)

        // Leaving the pane closes it too.
        settings.openPane(SettingsPaneId.Models)
        models.openPicker(ModelPickTarget.Main, "", "")
        settings.openPane(SettingsPaneId.Webhooks)
        assertNull(models.state.value.picking)
    }

    @Test
    fun eachPartLoadsOnItsOwnOnAnOlderGateway() = settingsPagesWithModel(directory) { fake, model ->
        val models = model.settings.models
        fake.fail["modelMoa"] = HermesException.Unavailable("This gateway is too old to load Mixture-of-Agents presets.")
        model.settings.selectScope(default)
        models.load()
        assertEquals("claude-sonnet-4", models.state.value.info?.value?.model)
        assertNotNull(models.state.value.options?.value)
        assertNotNull(models.state.value.auxiliary?.value)
        assertEquals("This gateway is too old to load Mixture-of-Agents presets.", models.state.value.moa?.error)
        assertNull(models.state.value.moaDraft)
        assertNull("only the MoA part shows the failure", models.state.value.error)

        // A part that had loaded keeps its value; the error goes to the banner.
        fake.fail.clear()
        fake.fail["settingsModelInfo"] = HermesException.Unavailable("info timed out")
        models.load(force = true)
        assertEquals("claude-sonnet-4", models.state.value.info?.value?.model)
        assertEquals("info timed out", models.state.value.error)
    }

    @Test
    fun aLateAnswerFromTheScopeLeftBehindNeverLands() = settingsPagesWithModel(directory) { fake, model ->
        val settings = model.settings
        val models = settings.models
        settings.selectScope(default)
        models.load()
        val gate = CompletableDeferred<Unit>()
        fake.writeGates.add(gate)
        val write = settings.launch { models.assignMain("openai", "gpt-5") }
        settingsEventually("assignment in flight") { fake.calls("settingsModelSet").size == 1 }
        assertTrue(models.state.value.saving)
        settings.selectScope(work)
        assertFalse(models.state.value.saving)
        models.load()
        gate.complete(Unit)
        write.join()
        assertNull(models.state.value.notice)
        assertEquals("claude-sonnet-4", models.state.value.info?.value?.model)

        settings.selectScope(ProfileScope("g1", "ghost"))
        assertFalse(models.assignMain("openai", "gpt-5"))
        assertEquals(SettingsController.WRITE_SCOPE_LOST, models.state.value.error)
        assertEquals(1, fake.calls("settingsModelSet").size)
    }
}
