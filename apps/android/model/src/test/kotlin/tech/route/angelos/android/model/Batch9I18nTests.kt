package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.i18nBundledLocales
import tech.route.angelos.android.core.i18nBundledMessages
import tech.route.angelos.android.core.i18nEnglishOnlyMessages
import tech.route.angelos.android.core.i18nNormalizeAppLocale
import tech.route.angelos.android.core.i18nResolve
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM port of `Batch9I18nTests.swift`: the 9 bundled languages and their aliases, the persisted
 * app language and its RTL flag, the gateway overlay with the English-only locklist, an old
 * gateway (-32601), and a disconnect that cancels a slow catalog sync.
 */
class Batch9I18nTests {
    @get:Rule
    val directory = TemporaryFolder()

    private fun normalize(raw: String) = i18nNormalizeAppLocale(raw, emptyList())
    private fun resolve(key: String, lang: String, overlay: Map<String, String> = emptyMap()) =
        i18nResolve(key, lang, overlay, null)

    @Test
    fun bundledLanguagesCoverAllNineLocalesAndNormalizeAliases() {
        val bundled = i18nBundledLocales()
        assertEquals(listOf("en", "zh", "zh-hant", "ja", "ar", "ru", "fr", "de", "es"), bundled.map { it.id })
        assertEquals(listOf("ar"), bundled.filter { it.isRtl }.map { it.id })

        assertEquals("zh-hant", normalize("zh-TW"))
        assertEquals("zh-hant", normalize("zh_HK"))
        assertEquals("zh", normalize("zh-CN"))
        assertEquals("ja", normalize("ja-JP"))
        assertEquals("ar", normalize("ar-SA"))
        assertEquals("en", normalize("xx-UNKNOWN"))

        for (locale in bundled) {
            for (key in listOf("settings.title", "common.save", "language.label", "language.description")) {
                assertTrue("Missing $key for ${locale.id}", resolve(key, locale.id).isNotEmpty())
            }
            val messages = i18nBundledMessages(locale.id)
            assertNull("Invented settings.general.language must not exist in ${locale.id}", messages["settings.general.language"])
            assertNull("Invented settings.general.lockedNotice must not exist in ${locale.id}", messages["settings.general.lockedNotice"])
        }
        assertEquals("Language", resolve("language.label", "en"))
        assertEquals("言語", resolve("language.label", "ja"))
        assertEquals("設定", resolve("settings.title", "ja"))
        assertEquals("الإعدادات", resolve("settings.title", "ar"))
        assertEquals("Capacités", resolve("nav.capabilities", "fr"))
    }

    @Test
    fun localeSelectionPersistsAcrossModelRestartAndSwitchesRTL() {
        val prefs = InMemoryPreferences()
        opsWithModel(directory, prefs) { manager, core, _, model ->
            val i18n = model.i18n
            assertEquals("en", i18n.state.value.selectedLocale)
            assertFalse(i18n.state.value.isRTL)

            i18n.selectAppLocale("ar-EG")
            assertEquals("ar", i18n.state.value.selectedLocale)
            assertTrue(i18n.state.value.isRTL)
            assertEquals("ar", prefs.appLocale())
            assertEquals("الإعدادات", i18n.localized("settings.title"))

            // A new model over the same preferences restores RTL Arabic cleanly.
            val reloaded = AppModel(
                manager = manager,
                client = OpsI18nFakeGateway(core),
                preferences = prefs,
                mainDispatcher = kotlinx.coroutines.Dispatchers.Unconfined,
                ioDispatcher = kotlinx.coroutines.Dispatchers.Unconfined,
                hostResolver = { emptyArray() },
            )
            try {
                assertEquals("ar", reloaded.i18n.state.value.selectedLocale)
                assertTrue(reloaded.i18n.state.value.isRTL)
            } finally {
                reloaded.close()
            }

            i18n.selectAppLocale("zh-TW")
            assertEquals("zh-hant", i18n.state.value.selectedLocale)
            assertFalse(i18n.state.value.isRTL)
            assertEquals("設定", i18n.localized("settings.title"))
        }
    }

    @Test
    fun gatewayCatalogOverlayMergesTranslatableKeysAndLocksSecurityBillingLegalEnglishOnly() {
        opsWithModel(directory, configure = { fake ->
            fake.catalogs["ja"] = mapOf(
                "settings.title" to "設定（ゲートウェイ）",
                "language.label" to "表示言語",
                "language.description" to "UIの言語を選びます。",
                "nav.commandCenter" to "コマンドセンター（拡張）",
                "billingBlock.titleNous" to "クレジット切れ（日本語禁止）",
                "billingBlock.customExtension" to "カスタム請求（日本語禁止）",
                "butterbar.legal.terms" to "利用規約（日本語禁止）",
                "skills.plugins.updateConsentConfirm" to "プラグイン同意（日本語禁止）",
                "skills.plugins.updateScanBlocked" to "ブロック済み（日本語禁止）",
                "settings.gateway.sshTrustHint" to "SSH信頼（日本語禁止）",
                "sendDiagnostics.privacyNotice" to "プライバシー（日本語禁止）",
                "shell.statusbar.yoloOn" to "YOLO警告（日本語禁止）",
                "desktop.yoloArmed" to "YOLOチャット（日本語禁止）",
                "skillDeepLink.installDescription" to "スキルインストール（日本語禁止）",
                "assistant.catalogInstall.securityHeading" to "セキュリティスキャン（日本語禁止）",
                "settings.gateway.modeLanDetail" to "LAN公開（日本語禁止）",
                "settings.model.subagents.routing.daybreakHint" to "委任ヒント（日本語禁止）",
                "connectors.disclaimer" to "コネクタ（日本語禁止）",
                "commandCenter.maintenance.securityAuditDesc" to "監査（日本語禁止）",
            )
        }) { _, _, _, model ->
            val i18n = model.i18n
            i18n.selectAppLocale("ja")
            eventually("ja overlay synced") { i18n.state.value.syncedLocale == "ja" }

            assertEquals("設定（ゲートウェイ）", i18n.localized("settings.title"))
            assertEquals("表示言語", i18n.localized("language.label"))
            assertEquals("UIの言語を選びます。", i18n.localized("language.description"))
            assertEquals("コマンドセンター（拡張）", i18n.localized("nav.commandCenter"))

            val lockedKeys = i18n.lockedEnglishOnlyKeys
            for (key in listOf(
                "billingBlock.titleNous", "butterbar.legal.terms", "settings.gateway.sshTrustHint",
                "shell.statusbar.yoloOn", "desktop.yoloArmed",
            )) {
                assertTrue(key, key in lockedKeys)
            }

            val englishOnly = i18nEnglishOnlyMessages()
            for (key in listOf(
                "billingBlock.titleNous",
                "butterbar.legal.terms",
                "skills.plugins.updateConsentConfirm",
                "settings.gateway.sshTrustHint",
                "sendDiagnostics.privacyNotice",
                "shell.statusbar.yoloOn",
                "desktop.yoloArmed",
                "skillDeepLink.installDescription",
                "assistant.catalogInstall.securityHeading",
                "settings.model.subagents.routing.daybreakHint",
                "connectors.disclaimer",
                "commandCenter.maintenance.securityAuditDesc",
            )) {
                assertTrue("Expected locked key: $key", i18n.isLockedEnglishOnlyKey(key))
                assertNull("Locked key $key leaked into gatewayOverlay", i18n.state.value.gatewayOverlay[key])
                val expectedEnglish = englishOnly[key]
                assertNotNull(expectedEnglish)
                assertEquals(expectedEnglish, i18n.localized(key))
                assertEquals(expectedEnglish, resolve(key, "ar", mapOf(key to "محاولة ترجمة")))
            }
            assertTrue(i18n.isLockedEnglishOnlyKey("skills.plugins.updateScanBlocked"))
            assertNull(i18n.state.value.gatewayOverlay["skills.plugins.updateScanBlocked"])
            assertTrue(i18n.isLockedEnglishOnlyKey("settings.gateway.modeLanDetail"))
            assertNull(i18n.state.value.gatewayOverlay["settings.gateway.modeLanDetail"])
            val blocked = i18n.state.value.blockedLockedKeys
            assertTrue("billingBlock.titleNous" in blocked)
            assertTrue("billingBlock.customExtension" in blocked)
            assertTrue("skills.plugins.updateScanBlocked" in blocked)
        }
    }

    @Test
    fun olderGatewayMinus32601ShowsGatewayTooOldAndKeepsBundledLocales() {
        opsWithModel(directory, configure = { it.languagesError = HermesException.Rpc(-32601L, "Method not found") }) { _, _, _, model ->
            val i18n = model.i18n
            i18n.selectAppLocale("fr")
            eventually("gateway too old notice") { i18n.state.value.gatewayTooOldMessage != null }

            assertTrue(i18n.state.value.gatewayTooOldMessage!!.contains("too old", ignoreCase = true))
            assertEquals(i18nBundledLocales().map { it.id }, i18n.state.value.availableLanguages.map { it.id })
            assertEquals("Paramètres", i18n.localized("settings.title"))
        }
    }

    @Test
    fun disconnectCancelsSlowCatalogSyncWithoutApplyingStaleOverlay() {
        opsWithModel(directory, configure = { fake ->
            fake.catalogDelayMs = 150
            fake.catalogs["es"] = mapOf("common.save" to "Guardar desde gateway")
        }) { _, _, fake, model ->
            val i18n = model.i18n
            // Let the connect-time English sync settle first.
            eventually("en synced") { i18n.state.value.syncedLocale == "en" }

            i18n.selectAppLocale("es")
            // The catalog read is now in flight (inside its delay) when the gateway is disconnected.
            eventually("catalog requested") { fake.calls("i18nCatalog").isNotEmpty() }
            model.disconnect("g1")
            model.connections.first { it["g1"] == ConnectionState.Disconnected }

            delay(220)
            assertNull(i18n.state.value.syncedGatewayId)
            assertTrue(i18n.state.value.gatewayOverlay.isEmpty())
            assertFalse(i18n.state.value.isSyncing)
            // The local language stays Spanish with its bundled strings intact.
            assertEquals("es", i18n.state.value.selectedLocale)
            assertEquals("Guardar cambios", i18n.localized("common.save"))
        }
    }
}
