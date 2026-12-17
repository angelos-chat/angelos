package tech.route.angelos.android.ui

import android.text.format.DateFormat
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.designsystem.AngelosTheme
import java.text.SimpleDateFormat
import java.time.Instant
import java.time.OffsetDateTime
import java.time.ZoneId
import java.util.Date
import java.util.Locale
import java.util.TimeZone

/*
 * The row language of the Settings pages built from the iOS panes (the settings sketch's
 * `.group`, `.ghead`, `.card`, `.row`, `.gnote`, `.seg`): groups of rows on rounded SURFACE cards,
 * a hairline between rows, the value MUTED on the right and a FAINT chevron where a row opens
 * something.
 */

/** Test tag on a page's list row for one of its items (a webhook, a job, a profile). */
internal fun settingsItemTag(id: String) = "settings-item-$id"

/** Test tag on the open item of a page ([tech.route.angelos.android.model.SettingsShellState.detail]). */
internal const val SETTINGS_DETAIL_TAG = "settings-detail"

private val GroupShape = RoundedCornerShape(16.dp)
private val SegmentsShape = RoundedCornerShape(11.dp)
private val SegmentShape = RoundedCornerShape(8.dp)

/** A page's scrolling column of groups (the sketch's `.scroll`). */
@Composable
internal fun MonoPage(modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    Column(
        modifier.verticalScroll(rememberScrollState()).padding(start = 14.dp, end = 14.dp, top = 8.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(20.dp),
        content = content,
    )
}

/** A group: its header, its rows on one card, and a note under the card. */
@Composable
internal fun MonoGroup(
    modifier: Modifier = Modifier,
    header: String? = null,
    note: String? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val colors = AngelosTheme.colors
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        header?.let {
            Text(
                it,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = colors.muted,
                modifier = Modifier.padding(horizontal = 6.dp).semantics { heading() },
            )
        }
        Surface(shape = GroupShape, color = colors.surface, modifier = Modifier.fillMaxWidth()) {
            Column(content = content)
        }
        note?.let { MonoNote(it) }
    }
}

/** A group's footnote (`.gnote`). */
@Composable
internal fun MonoNote(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        style = MaterialTheme.typography.bodySmall,
        color = AngelosTheme.colors.muted,
        modifier = modifier.padding(horizontal = 6.dp),
    )
}

/** The hairline between two rows of a card, from the text's edge. */
@Composable
internal fun MonoDivider() {
    HorizontalDivider(Modifier.padding(start = 14.dp), thickness = 1.dp, color = AngelosTheme.colors.border)
}

/**
 * One row: the title (and a [subtitle] under it), the [value] on the right ([mono] for a model or
 * a path), whatever [trailing] holds, and a chevron where it opens something.
 */
@Composable
internal fun MonoRow(
    title: String,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    value: String? = null,
    mono: Boolean = false,
    chevron: Boolean = false,
    enabled: Boolean = true,
    selected: Boolean = false,
    subtitleColor: Color? = null,
    onClick: (() -> Unit)? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    val colors = AngelosTheme.colors
    Row(
        modifier
            .fillMaxWidth()
            .then(if (selected) Modifier.background(colors.selected) else Modifier)
            .then(if (onClick != null) Modifier.clickable(enabled = enabled, onClick = onClick) else Modifier)
            .heightIn(min = 52.dp)
            .padding(horizontal = 14.dp, vertical = 11.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                title,
                style = MaterialTheme.typography.bodyLarge,
                color = if (enabled) colors.text else colors.faint,
            )
            subtitle?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = subtitleColor ?: colors.muted,
                    maxLines = 3,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        value?.let {
            Text(
                it,
                style = MaterialTheme.typography.bodyMedium,
                fontFamily = if (mono) FontFamily.Monospace else null,
                color = colors.muted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.widthIn(max = 200.dp),
            )
        }
        trailing?.invoke()
        if (chevron) {
            Icon(
                Icons.AutoMirrored.Filled.KeyboardArrowRight,
                contentDescription = null,
                tint = colors.faint,
                modifier = Modifier.size(20.dp),
            )
        }
    }
}

/** A row that is a switch: the whole row toggles it. */
@Composable
internal fun MonoSwitchRow(
    title: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    enabled: Boolean = true,
) {
    MonoRow(
        title = title,
        subtitle = subtitle,
        enabled = enabled,
        modifier = modifier.toggleable(value = checked, enabled = enabled, role = Role.Switch, onValueChange = onCheckedChange),
        trailing = { Switch(checked = checked, onCheckedChange = null, enabled = enabled) },
    )
}

/** A row that is an action: its words in TEXT (or DANGER for a destructive one), with an optional icon. */
@Composable
internal fun MonoActionRow(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    destructive: Boolean = false,
    enabled: Boolean = true,
) {
    val colors = AngelosTheme.colors
    val tint = when {
        !enabled -> colors.faint
        destructive -> colors.danger
        else -> colors.text
    }
    Row(
        modifier
            .fillMaxWidth()
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .heightIn(min = 52.dp)
            .padding(horizontal = 14.dp, vertical = 11.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        icon?.let { Icon(it, contentDescription = null, tint = tint, modifier = Modifier.size(18.dp)) }
        Text(text, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium, color = tint)
    }
}

/** A row of text alone: a description, an empty list's words, a prompt; [mono] for code. */
@Composable
internal fun MonoTextRow(
    text: String,
    modifier: Modifier = Modifier,
    muted: Boolean = false,
    mono: Boolean = false,
    color: Color? = null,
    selectable: Boolean = false,
) {
    val colors = AngelosTheme.colors
    val content = @Composable {
        Text(
            text,
            style = if (mono) MaterialTheme.typography.bodyMedium else MaterialTheme.typography.bodyLarge,
            fontFamily = if (mono) FontFamily.Monospace else null,
            color = color ?: if (muted) colors.muted else colors.text,
        )
    }
    Box(modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp)) {
        if (selectable) SelectionContainer { content() } else content()
    }
}

/** A text field inside a group's card. */
@Composable
internal fun MonoField(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    Box(modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 8.dp)) { content() }
}

/** A part still loading (a spinner), or one that failed (its error and Retry). */
@Composable
internal fun MonoLoadRow(error: String?, onRetry: () -> Unit) {
    if (error == null) {
        Box(Modifier.fillMaxWidth().padding(16.dp), contentAlignment = Alignment.Center) {
            CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.dp)
        }
    } else {
        MonoTextRow(error, color = AngelosTheme.colors.danger)
        MonoDivider()
        MonoActionRow(stringResource(R.string.chat_retry), onClick = onRetry)
    }
}

/** The pane's banner: an error in DANGER, else a notice in MUTED. */
@Composable
internal fun MonoBanner(error: String?, notice: String?, modifier: Modifier = Modifier) {
    val colors = AngelosTheme.colors
    val (text, color) = when {
        error != null -> error to colors.danger
        notice != null -> notice to colors.muted
        else -> return
    }
    Text(
        text,
        style = MaterialTheme.typography.bodyMedium,
        color = color,
        modifier = modifier.fillMaxWidth().padding(horizontal = 6.dp).testTag("settings-banner"),
    )
}

/** Back from an open item to its page's list, where no top bar arrow does it (a wide window). */
@Composable
internal fun MonoBackRow(label: String, onBack: () -> Unit) {
    val colors = AngelosTheme.colors
    Row(
        Modifier
            .clip(RoundedCornerShape(10.dp))
            .clickable(role = Role.Button, onClick = onBack)
            .padding(horizontal = 6.dp, vertical = 6.dp)
            .testTag("settings-detail-back"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = null, tint = colors.muted, modifier = Modifier.size(18.dp))
        Text(label, style = MaterialTheme.typography.bodyMedium, color = colors.muted)
    }
}

/** A few choices as one segmented control (`.seg`): the chosen one filled with the accent. */
@Composable
internal fun <T> MonoSegmented(
    options: List<T>,
    selected: T?,
    label: @Composable (T) -> String,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val colors = AngelosTheme.colors
    Row(
        modifier.selectableGroup()
            .background(colors.window, SegmentsShape)
            .border(1.dp, colors.border, SegmentsShape)
            .padding(3.dp),
        horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        for (option in options) {
            val on = option == selected
            Text(
                label(option),
                style = MaterialTheme.typography.labelLarge,
                fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal,
                color = if (on) colors.onAccent else colors.muted,
                maxLines = 1,
                modifier = Modifier
                    .clip(SegmentShape)
                    .background(if (on) colors.accent else Color.Transparent)
                    .selectable(selected = on, enabled = enabled, role = Role.RadioButton, onClick = { onSelect(option) })
                    .padding(horizontal = 11.dp, vertical = 5.dp),
            )
        }
    }
}

/**
 * A row choosing one of [options] (value → label): the chosen one's label as its value, a menu of
 * the others on a tap (the iOS `Picker` rows). A value outside the list still shows as it is.
 */
@Composable
internal fun MonoPickerRow(
    title: String,
    selected: String,
    options: List<Pair<String, String>>,
    onSelect: (String) -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    enabled: Boolean = true,
    mono: Boolean = false,
) {
    var expanded by remember { mutableStateOf(false) }
    Box(modifier) {
        MonoRow(
            title = title,
            subtitle = subtitle,
            value = options.firstOrNull { it.first == selected }?.second ?: selected,
            mono = mono,
            enabled = enabled,
            onClick = { expanded = true },
            trailing = {
                Icon(Icons.Filled.ArrowDropDown, contentDescription = null, tint = AngelosTheme.colors.faint, modifier = Modifier.size(20.dp))
            },
        )
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            for ((value, label) in options) {
                DropdownMenuItem(
                    text = { Text(label) },
                    onClick = {
                        expanded = false
                        if (value != selected) onSelect(value)
                    },
                )
            }
        }
    }
}

/** A trailing word on a row, such as "Default" on the default route. */
@Composable
internal fun MonoBadge(text: String) {
    val colors = AngelosTheme.colors
    Text(
        text,
        style = MaterialTheme.typography.labelSmall,
        fontWeight = FontWeight.SemiBold,
        color = colors.muted,
        modifier = Modifier.clip(RoundedCornerShape(999.dp)).background(colors.surfaceAlt).padding(horizontal = 7.dp, vertical = 2.dp),
    )
}

/** A time the gateway sent (ISO 8601) as a short local date and time (`adminDate`); one it can't read shows as it is. */
internal fun settingsDate(iso: String?): String? {
    if (iso.isNullOrEmpty()) return null
    val instant = runCatching { OffsetDateTime.parse(iso).toInstant() }.getOrNull()
        ?: runCatching { Instant.parse(iso) }.getOrNull()
        ?: return iso
    return settingsShortDate(instant.toEpochMilli())
}

internal fun settingsShortDate(epochMs: Long): String {
    val pattern = DateFormat.getBestDateTimePattern(Locale.getDefault(), "MMMdHm")
    return SimpleDateFormat(pattern, Locale.getDefault()).apply { timeZone = TimeZone.getTimeZone(ZoneId.systemDefault()) }.format(Date(epochMs))
}

/** A reasoning level's name as the pickers show it ("xhigh" → "Xhigh", as iOS capitalises it). */
internal fun reasoningLabel(level: String): String = level.replaceFirstChar { it.uppercase() }
