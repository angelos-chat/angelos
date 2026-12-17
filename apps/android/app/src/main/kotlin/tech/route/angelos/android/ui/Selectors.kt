package tech.route.angelos.android.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenu
import androidx.compose.material3.ExposedDropdownMenuAnchorType
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.foundation.layout.size
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R

/**
 * The app's one picker pattern: a read-only field that shows the selected value under its
 * [label] with a chevron, and a menu anchored to it (`ExposedDropdownMenuBox`) that matches the
 * field's width and stays on screen, scrolling when the options don't fit. Each option can carry
 * a [optionDetail] line (a backend's status, say). With one option there is nothing to pick: the
 * field just states it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun <T> SelectorField(
    label: String,
    options: List<T>,
    selected: T?,
    optionLabel: (T) -> String,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    optionDetail: (T) -> String? = { null },
    supportingText: String? = null,
    supportingColor: Color = Color.Unspecified,
    fieldTag: String? = null,
    optionTag: (T) -> String? = { null },
) {
    var expanded by remember { mutableStateOf(false) }
    val choosable = enabled && options.size > 1
    val open = expanded && choosable
    ExposedDropdownMenuBox(expanded = open, onExpandedChange = { expanded = it && choosable }, modifier = modifier) {
        OutlinedTextField(
            value = selected?.let(optionLabel).orEmpty(),
            onValueChange = {},
            readOnly = true,
            enabled = enabled,
            singleLine = true,
            label = { Text(label, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            trailingIcon = if (options.size > 1) {
                { ExposedDropdownMenuDefaults.TrailingIcon(expanded = open) }
            } else {
                null
            },
            // Unspecified keeps the field's own supporting-text color.
            supportingText = supportingText?.let { text -> { Text(text, color = supportingColor) } },
            modifier = Modifier.fillMaxWidth()
                .menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable, enabled = choosable)
                .then(if (fieldTag != null) Modifier.testTag(fieldTag) else Modifier),
        )
        ExposedDropdownMenu(expanded = open, onDismissRequest = { expanded = false }) {
            for (option in options) {
                val isSelected = option == selected
                DropdownMenuItem(
                    text = {
                        Column {
                            Text(
                                optionLabel(option),
                                fontWeight = if (isSelected) FontWeight.SemiBold else null,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            optionDetail(option)?.takeIf { it.isNotBlank() }?.let { detail ->
                                Text(
                                    detail,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    },
                    trailingIcon = if (isSelected) {
                        { Icon(Icons.Filled.Check, contentDescription = null) }
                    } else {
                        null
                    },
                    onClick = {
                        expanded = false
                        if (!isSelected) onSelect(option)
                    },
                    contentPadding = ExposedDropdownMenuDefaults.ItemContentPadding,
                    modifier = Modifier.semantics { this.selected = isSelected }
                        .then(optionTag(option)?.let { Modifier.testTag(it) } ?: Modifier),
                )
            }
        }
    }
}

/**
 * The one header style for every section that opens and closes (the chat list's Projects,
 * Scheduled, Telegram groups and topics, and Capabilities' sections), after the macOS sidebar's
 * disclosure rows: a chevron on the leading side that points at the title when closed and down
 * when open, the title, and a quiet count at the end. No filled box. A [nested] header (a project
 * or a forum topic) sits indented and a size smaller. It announces Expanded / Collapsed. In a lazy
 * list, give the rows it reveals their own keys and `animateItem()` so they slide in below it.
 */
@Composable
internal fun CollapsibleHeader(
    title: String,
    expanded: Boolean,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier,
    count: Int? = null,
    nested: Boolean = false,
    leading: String? = null,
    contentPadding: PaddingValues = PaddingValues(start = if (nested) 28.dp else 8.dp, end = 16.dp),
    /**
     * A control after the header (a menu button), outside the toggling row so it keeps its own
     * semantics and its own 48 dp target; the header takes the room before it.
     */
    trailing: (@Composable () -> Unit)? = null,
) {
    if (trailing == null) {
        DisclosureRow(title, expanded, onToggle, modifier.fillMaxWidth(), count, nested, leading, contentPadding)
    } else {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            DisclosureRow(title, expanded, onToggle, modifier.weight(1f), count, nested, leading, contentPadding)
            trailing()
        }
    }
}

@Composable
private fun DisclosureRow(
    title: String,
    expanded: Boolean,
    onToggle: () -> Unit,
    modifier: Modifier,
    count: Int?,
    nested: Boolean,
    leading: String?,
    contentPadding: PaddingValues,
) {
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    // Down when open; toward the reading direction's end when closed.
    val turn by animateFloatAsState(if (expanded) 0f else if (rtl) 90f else -90f, turnSpec(), label = "chevron")
    val state = stringResource(if (expanded) R.string.chat_section_expanded else R.string.chat_section_collapsed)
    Row(
        modifier.heightIn(min = 48.dp)
            .clickable(role = Role.Button, onClick = onToggle)
            .semantics { stateDescription = state }
            .padding(contentPadding),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Icon(
            Icons.Filled.KeyboardArrowDown,
            contentDescription = null,
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.size(if (nested) 18.dp else 20.dp).rotate(turn),
        )
        if (leading != null) {
            Text(leading, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        Text(
            title,
            style = if (nested) MaterialTheme.typography.labelLarge else MaterialTheme.typography.titleSmall,
            fontWeight = if (nested) FontWeight.Medium else FontWeight.SemiBold,
            color = MaterialTheme.colorScheme.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (count != null) {
            Text(count.toString(), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

/**
 * A label that groups rows but does not fold (a profile's name, Pinned, Recent, Needs you): small,
 * quiet, with an optional count; [accent] for the one that asks for attention.
 */
@Composable
internal fun SectionLabel(
    title: String,
    modifier: Modifier = Modifier,
    count: Int? = null,
    accent: Boolean = false,
    nested: Boolean = false,
) {
    Row(
        modifier.fillMaxWidth().padding(start = if (nested) 34.dp else 16.dp, end = 16.dp, top = 12.dp, bottom = 4.dp)
            .semantics { heading() },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            title,
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            color = if (accent) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (count != null) {
            Text(count.toString(), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}
