package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.model.ConnectionState

@Composable
internal fun GatewayScopeMenu(
    gateways: List<GatewayConfig>,
    active: GatewayConfig?,
    connections: Map<String, ConnectionState>,
    showAll: Boolean,
    enabled: Boolean,
    onSelect: (String) -> Unit,
    onToggleAll: () -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    val allLabel = stringResource(R.string.chat_all_gateways)
    Box {
        // The app bar measures its actions first. The text may shrink within the remaining width.
        TextButton(
            onClick = { expanded = true },
            enabled = enabled,
            modifier = Modifier.testTag("gateway-switch"),
        ) {
            Text(
                if (showAll) allLabel else active?.name.orEmpty(),
                modifier = Modifier.weight(1f, fill = false),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Icon(Icons.Filled.KeyboardArrowDown, contentDescription = null, modifier = Modifier.size(20.dp))
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            for (gateway in gateways) {
                val checked = !showAll && gateway.id == active?.id
                val connection = connections[gateway.id] ?: ConnectionState.Disconnected
                val statusText = if (gateway.paused) {
                    R.string.gateway_status_paused
                } else {
                    when (connection) {
                        ConnectionState.Disconnected -> R.string.gateway_status_disconnected
                        ConnectionState.Connecting -> R.string.chat_connecting
                        ConnectionState.Connected -> R.string.gateway_status_connected
                        is ConnectionState.Reconnecting -> R.string.chat_reconnecting
                        is ConnectionState.Failed -> R.string.gateway_status_failed
                    }
                }
                val status = stringResource(statusText)
                DropdownMenuItem(
                    text = {
                        Text(
                            text = if (gateway.paused) "${gateway.name} · $status" else gateway.name,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.dimIfPaused(gateway.paused),
                        )
                    },
                    leadingIcon = {
                        if (gateway.paused) {
                            Icon(
                                painter = painterResource(R.drawable.ic_pause),
                                contentDescription = null,
                                tint = MaterialTheme.colorScheme.outline,
                            )
                        } else {
                            val statusIcon = when (connection) {
                                ConnectionState.Disconnected -> Icons.Filled.Close
                                ConnectionState.Connecting -> Icons.Filled.Refresh
                                ConnectionState.Connected -> Icons.Filled.CheckCircle
                                is ConnectionState.Reconnecting -> Icons.Filled.Refresh
                                is ConnectionState.Failed -> Icons.Filled.Warning
                            }
                            Icon(statusIcon, contentDescription = null, tint = connection.dotColor())
                        }
                    },
                    trailingIcon = if (checked) {
                        { Icon(Icons.Filled.Check, contentDescription = null) }
                    } else null,
                    modifier = Modifier.testTag("gateway-switch-item-${gateway.id}").semantics {
                        selected = checked
                        stateDescription = status
                    },
                    onClick = {
                        expanded = false
                        onSelect(gateway.id)
                    },
                )
            }
            HorizontalDivider()
            DropdownMenuItem(
                text = { Text(allLabel) },
                trailingIcon = { Switch(checked = showAll, onCheckedChange = null) },
                modifier = Modifier.testTag("gateway-switch-all").semantics {
                    role = Role.Switch
                    toggleableState = ToggleableState(showAll)
                },
                onClick = {
                    expanded = false
                    onToggleAll()
                },
            )
        }
    }
}
