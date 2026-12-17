package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesException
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
 * JVM port of the Vault cases of `Batch8VaultBillingTests.swift`. The billing and plan cases
 * (charge, poller, Auto-Reload, keep going, step-up, plan changes) are Phase A11 Pass 2; where a
 * Swift case covers both, only its vault half is ported.
 */
class Batch8VaultTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val profiles = mapOf("g1" to listOf("default", "free", "work"))

    @Test
    fun vaultUnlockWipesPasswordImmediatelyAddValidatesAndPaneSwitchScrubsSecrets() =
        settingsWithModel(directory, profiles = profiles) { fake, model ->
            val settings = model.settings
            val vault = settings.vault
            settings.selectScope(ProfileScope("g1", "default"))

            vault.load()
            assertEquals(listOf("GitHub"), vault.state.value.items?.value?.map { it.label })
            val bitwarden = vault.state.value.sources.first { it.name == "bitwarden" }
            assertFalse(bitwarden.unlocked)

            // A wrong password leaves the draft at once and the error stays inline.
            vault.beginUnlock(bitwarden)
            vault.setUnlockPassword("wrong-pw-never-retained")
            vault.submitUnlock()
            assertTrue(vault.state.value.unlockPassword.isEmpty())
            assertNotNull(vault.state.value.unlockError)

            vault.setUnlockPassword("correct-bw-pw")
            vault.submitUnlock()
            assertTrue(vault.state.value.unlockPassword.isEmpty())
            assertNull(vault.state.value.unlockTargetName)
            assertEquals(true, vault.state.value.sources.first { it.name == "bitwarden" }.unlocked)
            assertTrue("passwords never reach the call log", fake.calls.none { it.contains("bw-pw") })

            vault.lockSource("bitwarden")
            assertEquals(false, vault.state.value.sources.first { it.name == "bitwarden" }.unlocked)

            // An unsafe origin is refused before any request; then a valid add wipes its secrets.
            vault.presentAddForm()
            vault.updateAdd { it.copy(kind = "login", label = "Portal", origin = "javascript:alert(1)", identifier = "ada", password = "pw-should-clear") }
            vault.submitAdd()
            assertNotNull(vault.state.value.error)
            assertTrue(fake.calls("vaultAdd").isEmpty())

            vault.updateAdd { it.copy(origin = "https://portal.acme.test") }
            vault.submitAdd()
            assertTrue(vault.state.value.add.password.isEmpty())
            assertTrue(vault.state.value.add.otpSecret.isEmpty())
            assertFalse(vault.state.value.isAddFormPresented)
            assertEquals("pw-should-clear", fake.lastVaultAdd?.password)
            assertTrue(fake.calls.none { it.contains("pw-should-clear") })
            val added = vault.state.value.items?.value?.first { it.label == "Portal" }!!

            // Removal asks first (Owner Decision 2); cancel removes nothing.
            vault.requestRemove(added)
            val pendingRemove = vault.state.value.removeConfirmationTarget!!
            assertEquals(added.id, pendingRemove.id)
            assertEquals("nothing is removed before the user confirms", emptyList<String>(), fake.calls("vaultRemove"))
            vault.cancelRemove()
            assertEquals(emptyList<String>(), fake.calls("vaultRemove"))
            vault.requestRemove(added)
            vault.cancelRemove() // the dialog clears the target as it closes
            vault.executeRemove(pendingRemove)
            assertEquals(listOf("vaultRemove g1 ${added.id}"), fake.calls("vaultRemove"))
            assertFalse(vault.state.value.items?.value.orEmpty().any { it.id == added.id })

            // Leaving the Vault scrubs drafts, and neither the draft nor the state prints a secret.
            vault.presentAddForm()
            vault.updateAdd { it.copy(password = "draft-secret-123") }
            assertFalse(vault.state.value.add.toString().contains("draft-secret-123"))
            assertFalse(vault.state.value.toString().contains("draft-secret-123"))
            settings.openPane(SettingsPaneId.General)
            assertTrue(vault.state.value.add.password.isEmpty())
        }

    @Test
    fun vaultMapsOldGatewayUnavailable() = settingsWithModel(directory) { fake, model ->
        fake.vaultOldGatewayError = HermesException.Unavailable("This gateway is too old to list credential vault items.")
        model.settings.selectScope(ProfileScope("g1", "default"))
        model.settings.vault.load()
        val message = (model.settings.vault.state.value.items as LoadState.Failed).message
        assertTrue(message, message.contains("too old"))
    }

    /** A confirmed write never moves to another gateway when its own drops. */
    @Test
    fun writesStayOnTheirGatewayWhenItDrops() = settingsWithModel(
        directory,
        gateways = listOf(settingsTestGateway("g1"), settingsTestGateway("g2", isActive = false)),
    ) { fake, model ->
        val settings = model.settings
        settings.selectScope(ProfileScope("g1", "default"))
        settings.vault.load()
        val item = settings.vault.state.value.items?.value?.first()!!
        val source = settings.vault.state.value.sources.first { it.name == "bitwarden" }

        fake.dropConnection("g1")
        settingsEventually("g1 dropped") { !model.chat.isConnected("g1") }
        settings.vault.executeRemove(item)
        settings.vault.toggleSource(source, true)
        settings.vault.lockSource(null)
        settings.vault.beginUnlock(source)
        settings.vault.setUnlockPassword("correct-bw-pw")
        settings.vault.submitUnlock()

        assertEquals(ProfileScope("g1", "default"), settings.scope)
        for (method in listOf("vaultRemove", "vaultSourceSet", "vaultLock", "vaultUnlock")) {
            assertEquals("$method must not run on another gateway", emptyList<String>(), fake.calls(method))
        }
        assertEquals(SettingsController.WRITE_SCOPE_LOST, settings.vault.state.value.error)
        assertEquals(SettingsController.WRITE_SCOPE_LOST, settings.vault.state.value.unlockError)
        assertTrue("the password left the draft anyway", settings.vault.state.value.unlockPassword.isEmpty())
    }

    @Test
    fun closingSettingsClearsVaultSecretDrafts() = settingsWithModel(directory) { _, model ->
        val vault = model.settings.vault
        model.settings.selectScope(ProfileScope("g1", "default"))
        vault.presentAddForm()
        vault.updateAdd { it.copy(password = "pw", cardNumber = "4242424242424242", cvc = "123") }
        vault.beginUnlock(tech.route.angelos.android.core.VaultSource("bitwarden", "Bitwarden", false, true, false, true))
        vault.setUnlockPassword("master")

        model.settings.handleClosed()

        val s = vault.state.value
        assertTrue(s.add.password.isEmpty())
        assertTrue(s.add.cardNumber.isEmpty())
        assertTrue(s.add.cvc.isEmpty())
        assertTrue(s.unlockPassword.isEmpty())
        assertFalse(s.isAddFormPresented)
    }

    @Test
    fun vaultDropsStaleResponsesOnScopeSwitch() = settingsWithModel(directory, profiles = profiles) { fake, model ->
        model.settings.selectScope(ProfileScope("g1", "default"))
        fake.vaultDelayMs = 90
        val load = model.chat.onModel { model.settings.vault.load() }
        delay(15)
        model.settings.selectScope(ProfileScope("g1", "work"))
        load.join()
        assertNull(model.settings.vault.state.value.items)
    }

    /** Secret hygiene: the Vault's drafts clear on submit, cancel, pane leave, scope switch and close. */
    @Test
    fun vaultDraftsClearOnAllFiveTriggers() = settingsWithModel(directory, profiles = profiles) { _, model ->
        val settings = model.settings
        val vault = settings.vault
        val bitwarden = tech.route.angelos.android.core.VaultSource("bitwarden", "Bitwarden", false, true, false, true)
        fun fill() {
            vault.presentAddForm()
            vault.updateAdd {
                it.copy(kind = "login", label = "L", identifier = "ada", password = "pw-1", otpSecret = "otp-1", cardNumber = "4242", cvc = "999")
            }
            vault.beginUnlock(bitwarden)
            vault.setUnlockPassword("master-1")
        }
        fun assertCleared(what: String) {
            val s = vault.state.value
            assertEquals(what, "", s.add.password)
            assertEquals(what, "", s.add.otpSecret)
            assertEquals(what, "", s.add.cardNumber)
            assertEquals(what, "", s.add.cvc)
            assertEquals(what, "", s.unlockPassword)
        }
        settings.selectScope(ProfileScope("g1", "default"))
        settings.openPane(SettingsPaneId.Vault)

        fill()
        settings.selectScope(ProfileScope("g1", "work"))
        assertCleared("scope switch")

        fill()
        settings.openPane(SettingsPaneId.Keys)
        assertCleared("pane leave")

        settings.openPane(SettingsPaneId.Vault)
        fill()
        settings.handleClosed()
        assertCleared("Settings closed")

        fill()
        vault.cancelAdd()
        vault.cancelUnlock()
        assertCleared("cancel")

        fill()
        vault.submitUnlock() // wrong master password: refused, but it left the draft
        vault.submitAdd()
        assertCleared("submit")
    }
}
