package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.SshAnswers
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.SshPrompt
import tech.route.angelos.android.platform.SecretAlertDialog
import kotlinx.coroutines.launch

internal const val SSH_PASSPHRASE_FIELD_TAG = "ssh-passphrase-field"

/**
 * The host-key and passphrase dialogs a `connect_ssh` outcome raises, for whichever SSH gateway
 * has a pending [AppModel.sshPrompts] entry. Only ever shown for a connection explicitly started
 * from the UI the user is looking at (`AppModel.connect(interactive = true)`): a background
 * redial surfaces as a plain [tech.route.angelos.android.model.ConnectionState.Failed] instead.
 */
@Composable
fun SshPromptDialogs(model: AppModel, gateways: List<GatewayConfig>) {
    val prompts by model.sshPrompts.collectAsStateWithLifecycle()
    val entry = prompts.entries.firstOrNull() ?: return
    val gatewayId = entry.key
    val gateway = gateways.firstOrNull { it.id == gatewayId } ?: return
    val scope = rememberCoroutineScope()
    val hostLabel = gateway.sshHost ?: stringResource(R.string.ssh_prompt_this_host)

    when (val prompt = entry.value) {
        is SshPrompt.HostKeyUnknown -> AngelosAlertDialog(
            onDismissRequest = { model.cancelSshPrompt(gatewayId) },
            title = { Text(stringResource(R.string.ssh_host_key_verify_title, gateway.name)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        stringResource(R.string.ssh_host_key_verify_message, hostLabel),
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Text(
                        text = "${prompt.algorithm}\n${prompt.fingerprintSha256}",
                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                    )
                }
            },
            confirmButton = {
                Button(onClick = {
                    model.answerSshPrompt(gatewayId, SshAnswers(acceptedFingerprint = prompt.fingerprintSha256))
                }) {
                    Text(stringResource(R.string.ssh_host_key_accept))
                }
            },
            dismissButton = {
                TextButton(onClick = { model.cancelSshPrompt(gatewayId) }) {
                    Text(stringResource(R.string.gateway_cancel))
                }
            },
        )

        is SshPrompt.HostKeyChanged -> AngelosAlertDialog(
            onDismissRequest = { model.cancelSshPrompt(gatewayId) },
            title = {
                Text(
                    stringResource(R.string.ssh_host_key_changed_title, gateway.name),
                    color = MaterialTheme.colorScheme.error,
                )
            },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        stringResource(R.string.ssh_host_key_changed_message, hostLabel),
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Text(
                        text = "${prompt.algorithm}\n${prompt.fingerprintSha256}",
                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                    )
                }
            },
            confirmButton = {
                Button(
                    colors = ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    ),
                    onClick = {
                        scope.launch { model.forgetSshHostKeyAndReconnect(gatewayId) }
                    },
                ) {
                    Text(stringResource(R.string.ssh_host_key_forget_reconnect))
                }
            },
            dismissButton = {
                TextButton(onClick = { model.cancelSshPrompt(gatewayId) }) {
                    Text(stringResource(R.string.gateway_cancel))
                }
            },
        )

        is SshPrompt.PassphraseRequired -> {
            var passphrase by remember(gatewayId) { mutableStateOf("") }
            var savePassphrase by remember(gatewayId) { mutableStateOf(false) }
            SecretAlertDialog(
                onDismissRequest = { model.cancelSshPrompt(gatewayId) },
                title = { Text(stringResource(R.string.ssh_passphrase_title, gateway.name)) },
                text = {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (prompt.incorrect) {
                            Text(
                                stringResource(R.string.ssh_passphrase_incorrect),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.error,
                            )
                        }
                        NoPersonalizedLearning {
                            OutlinedTextField(
                                value = passphrase,
                                onValueChange = { passphrase = it },
                                label = { Text(stringResource(R.string.ssh_passphrase_label)) },
                                singleLine = true,
                                visualTransformation = PasswordVisualTransformation(),
                                keyboardOptions = KeyboardOptions(
                                    keyboardType = KeyboardType.Password,
                                    autoCorrectEnabled = false,
                                ),
                                modifier = Modifier.fillMaxWidth().testTag(SSH_PASSPHRASE_FIELD_TAG),
                            )
                        }
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 48.dp)
                                .toggleable(
                                    value = savePassphrase,
                                    role = Role.Switch,
                                    onValueChange = { savePassphrase = it },
                                ),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(stringResource(R.string.ssh_passphrase_save), modifier = Modifier.weight(1f))
                            Switch(checked = savePassphrase, onCheckedChange = null)
                        }
                    }
                },
                confirmButton = {
                    Button(
                        enabled = passphrase.isNotEmpty(),
                        onClick = {
                            model.answerSshPrompt(
                                gatewayId,
                                SshAnswers(passphrase = passphrase, savePassphrase = savePassphrase),
                            )
                        },
                    ) {
                        Text(stringResource(R.string.ssh_passphrase_unlock))
                    }
                },
                dismissButton = {
                    TextButton(onClick = { model.cancelSshPrompt(gatewayId) }) {
                        Text(stringResource(R.string.gateway_cancel))
                    }
                },
            )
        }
    }
}
