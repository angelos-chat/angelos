package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.core.I18nLocaleOption
import tech.route.angelos.android.core.i18nAppLocaleOption
import tech.route.angelos.android.model.AppModel

/**
 * The app language (`GatewaySettingsView.swift:178-205`): the 9 desktop languages plus any a
 * connected gateway's packs add. Choosing one sets the per-app language, so Android's own strings
 * and the layout direction follow.
 */
@Composable
internal fun LanguageSettingsSection(model: AppModel) {
    val state by model.i18n.state.collectAsStateWithLifecycle()
    val selected = state.availableLanguages.firstOrNull { it.id == state.selectedLocale }
        ?: i18nAppLocaleOption(state.selectedLocale)
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        // Build 6's selector; the field's label names the setting.
        SelectorField(
            label = model.i18n.localized("language.label"),
            options = state.availableLanguages,
            selected = selected,
            optionLabel = { it.pickerLabel() },
            onSelect = { model.i18n.selectAppLocale(it.id) },
            modifier = Modifier.fillMaxWidth(),
            fieldTag = "language-picker",
            optionTag = { "language-${it.id}" },
        )
        Text(
            model.i18n.localized("language.description"),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        val synced = state.syncedLocale
        if (synced != null && synced == state.selectedLocale) {
            Text(
                "Active language: ${i18nAppLocaleOption(synced).endonym}${if (state.isRTL) " (RTL layout)" else ""}",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        val tooOld = state.gatewayTooOldMessage
        val error = state.lastError
        when {
            tooOld != null -> Text(tooOld, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.tertiary)
            error != null -> Text(error, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
        }
    }
}

private fun I18nLocaleOption.pickerLabel(): String =
    if (isRtl) "$endonym ($englishName, RTL)" else "$endonym ($englishName)"
