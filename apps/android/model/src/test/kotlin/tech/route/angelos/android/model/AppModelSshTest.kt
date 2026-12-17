package tech.route.angelos.android.model

import tech.route.angelos.android.core.ConnectionStatus
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.core.SecretStore
import tech.route.angelos.android.core.SshAnswers
import tech.route.angelos.android.core.SshConnectOutcome
import java.lang.reflect.Proxy
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * `connect_ssh` outcomes driving [AppModel.sshPrompts] and [AppModel.connections]: each outcome
 * opens the right dialog for an interactive connect, and never for a background one (ANDROID-PLAN
 * §7.2 A5 accept criteria).
 */
class AppModelSshTest {
    @get:Rule
    val temp = TemporaryFolder()

    private class InMemoryStore : SecretStore {
        val map = ConcurrentHashMap<String, ByteArray>()
        override fun read(name: String): ByteArray? = map[name]
        override fun write(name: String, value: ByteArray) {
            map[name] = value
        }
        override fun delete(name: String) {
            map.remove(name)
        }
    }

    /** A fake [HermesClientInterface] whose `connectSsh` replays a queued outcome per call. */
    private class FakeSshClient {
        val outcomes = ArrayDeque<SshConnectOutcome>()
        var failWith: Throwable? = null
        val connectSshCalls = AtomicInteger(0)
        val forgetHostKeyCalls = AtomicInteger(0)
        val lastAnswers = AtomicReference<SshAnswers?>(null)

        val proxy: HermesClientInterface = Proxy.newProxyInstance(
            HermesClientInterface::class.java.classLoader,
            arrayOf(HermesClientInterface::class.java),
        ) { _, method, args ->
            when (method.name) {
                "connectSsh" -> {
                    connectSshCalls.incrementAndGet()
                    @Suppress("UNCHECKED_CAST")
                    val cont = args!!.last() as kotlin.coroutines.Continuation<Any?>
                    lastAnswers.set(args[1] as SshAnswers)
                    val failure = failWith
                    if (failure != null) {
                        cont.resumeWith(Result.failure(failure))
                    } else {
                        val outcome = if (outcomes.isEmpty()) SshConnectOutcome.Connected else outcomes.removeFirst()
                        cont.resumeWith(Result.success(outcome))
                    }
                    kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED
                }
                else -> {
                    // `UShort` is a Kotlin inline class: the JVM method name for `forgetSshHostKey`
                    // is mangled (`forgetSshHostKey-<hash>`) to avoid platform signature clashes.
                    if (method.name.startsWith("forgetSshHostKey")) {
                        forgetHostKeyCalls.incrementAndGet()
                    }
                    Unit
                }
            }
        } as HermesClientInterface
    }

    private suspend fun awaitState(model: AppModel, gatewayId: String, predicate: (ConnectionState) -> Boolean) {
        try {
            withTimeout(5_000) {
                while (!predicate(model.stateFor(gatewayId))) {
                    delay(10)
                }
            }
        } catch (e: Throwable) {
            throw AssertionError("Timed out waiting for $gatewayId; current state = ${model.stateFor(gatewayId)}", e)
        }
    }

    private suspend fun awaitPrompt(model: AppModel, gatewayId: String, predicate: (SshPrompt?) -> Boolean) {
        try {
            withTimeout(5_000) {
                while (!predicate(model.sshPrompts.value[gatewayId])) {
                    delay(10)
                }
            }
        } catch (e: Throwable) {
            throw AssertionError("Timed out waiting for $gatewayId's prompt; current = ${model.sshPrompts.value[gatewayId]}", e)
        }
    }

    @Test(timeout = 20_000)
    fun unknownHostKeyIsAcceptedThenConnects() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("unknown-hk")
                val manager = GatewayRegistry.open(dir, InMemoryStore())
                val fake = FakeSshClient()
                fake.outcomes.addLast(SshConnectOutcome.HostKeyUnknown("ssh-ed25519", "AA:BB:CC"))
                fake.outcomes.addLast(SshConnectOutcome.Connected)
                val model = AppModel(manager = manager, client = fake.proxy, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    model.addGateway(sshGateway("g-ssh"))

                    awaitPrompt(model, "g-ssh") { it is SshPrompt.HostKeyUnknown }
                    val prompt = model.sshPrompts.value["g-ssh"] as SshPrompt.HostKeyUnknown
                    assertEquals("AA:BB:CC", prompt.fingerprintSha256)
                    // No dialog should have failed the connection outright.
                    assertFalse(model.stateFor("g-ssh") is ConnectionState.Failed)

                    model.answerSshPrompt("g-ssh", SshAnswers(acceptedFingerprint = prompt.fingerprintSha256))

                    awaitState(model, "g-ssh") { it is ConnectionState.Connected }
                    assertNull(model.sshPrompts.value["g-ssh"])
                    assertEquals("AA:BB:CC", fake.lastAnswers.get()?.acceptedFingerprint)
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun changedHostKeyHasNoAcceptPathOnlyForgetAndReconnect() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("changed-hk")
                val manager = GatewayRegistry.open(dir, InMemoryStore())
                val fake = FakeSshClient()
                fake.outcomes.addLast(SshConnectOutcome.HostKeyChanged("ssh-ed25519", "DD:EE:FF"))
                fake.outcomes.addLast(SshConnectOutcome.Connected)
                val model = AppModel(manager = manager, client = fake.proxy, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    model.addGateway(sshGateway("g-ssh"))

                    awaitPrompt(model, "g-ssh") { it is SshPrompt.HostKeyChanged }
                    assertEquals(0, fake.forgetHostKeyCalls.get())

                    model.forgetSshHostKeyAndReconnect("g-ssh")

                    awaitState(model, "g-ssh") { it is ConnectionState.Connected }
                    assertEquals(1, fake.forgetHostKeyCalls.get())
                    assertNull(model.sshPrompts.value["g-ssh"])
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun passphraseRequiredIsSavedOrNotAsChosen() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("passphrase")
                val manager = GatewayRegistry.open(dir, InMemoryStore())
                val fake = FakeSshClient()
                fake.outcomes.addLast(SshConnectOutcome.PassphraseRequired("key-1"))
                fake.outcomes.addLast(SshConnectOutcome.Connected)
                val model = AppModel(manager = manager, client = fake.proxy, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    model.addGateway(sshGateway("g-ssh"))

                    awaitPrompt(model, "g-ssh") { it is SshPrompt.PassphraseRequired }
                    val prompt = model.sshPrompts.value["g-ssh"] as SshPrompt.PassphraseRequired
                    assertEquals("key-1", prompt.keyId)
                    assertFalse(prompt.incorrect)

                    model.answerSshPrompt("g-ssh", SshAnswers(passphrase = "s3cr3t", savePassphrase = true))

                    awaitState(model, "g-ssh") { it is ConnectionState.Connected }
                    assertEquals("s3cr3t", fake.lastAnswers.get()?.passphrase)
                    assertTrue(fake.lastAnswers.get()?.savePassphrase == true)
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun incorrectPassphraseRePromptsWithInlineError() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("bad-passphrase")
                val manager = GatewayRegistry.open(dir, InMemoryStore())
                val fake = FakeSshClient()
                fake.outcomes.addLast(SshConnectOutcome.PassphraseIncorrect("key-1"))
                val model = AppModel(manager = manager, client = fake.proxy, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    model.addGateway(sshGateway("g-ssh"))

                    awaitPrompt(model, "g-ssh") { it is SshPrompt.PassphraseRequired }
                    val prompt = model.sshPrompts.value["g-ssh"] as SshPrompt.PassphraseRequired
                    assertTrue(prompt.incorrect)
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun backgroundReconnectNeverPromptsAndSurfacesAsFailed() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("background")
                val manager = GatewayRegistry.open(dir, InMemoryStore())
                manager.addGateway(sshGateway("g-ssh"))
                val fake = FakeSshClient()
                fake.outcomes.addLast(SshConnectOutcome.HostKeyUnknown("ssh-ed25519", "11:22:33"))
                // AppModel's init calls connectAll(), a non-interactive path for every disconnected
                // gateway already in the registry: it must never open a dialog.
                val model = AppModel(manager = manager, client = fake.proxy, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    awaitState(model, "g-ssh") { it is ConnectionState.Failed }
                    assertNull(model.sshPrompts.value["g-ssh"])
                    val message = (model.stateFor("g-ssh") as ConnectionState.Failed).message
                    assertTrue(message.contains("Reconnect", ignoreCase = true))
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun cancellingAPromptDisconnectsWithoutRetrying() {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder("cancel")
                val manager = GatewayRegistry.open(dir, InMemoryStore())
                val fake = FakeSshClient()
                fake.outcomes.addLast(SshConnectOutcome.HostKeyUnknown("ssh-ed25519", "11:22:33"))
                val model = AppModel(manager = manager, client = fake.proxy, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    model.addGateway(sshGateway("g-ssh"))
                    awaitPrompt(model, "g-ssh") { it is SshPrompt.HostKeyUnknown }

                    model.cancelSshPrompt("g-ssh")

                    awaitState(model, "g-ssh") { it is ConnectionState.Disconnected }
                    assertNull(model.sshPrompts.value["g-ssh"])
                    assertEquals(1, fake.connectSshCalls.get())
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }

    @Test(timeout = 20_000)
    fun sshStoragePermissionDeniedDoesNotFlagLocalNetworkPermission() =
        assertSshPermissionFlag(
            HermesException.Storage("Permission denied (os error 13)"),
            statusMessage = "storage error: Permission denied (os error 13)",
            expected = false,
        )

    @Test(timeout = 20_000)
    fun sshHandshakeTimeoutDoesNotFlagLocalNetworkPermission() =
        assertSshPermissionFlag(
            HermesException.Timeout("SSH handshake"),
            statusMessage = "request timed out: SSH handshake",
            expected = false,
        )

    @Test(timeout = 20_000)
    fun sshTcpTimeoutToTailscaleFlagsLocalNetworkPermission() {
        val message = "The SSH host did not answer the TCP connection in time."
        assertSshPermissionFlag(HermesException.Connection(message), "connection error: $message", expected = true)
    }

    @Test(timeout = 20_000)
    fun sshTcpTimeoutToPublicHostDoesNotFlagLocalNetworkPermission() {
        val message = "The SSH host did not answer the TCP connection in time."
        assertSshPermissionFlag(
            HermesException.Connection(message),
            "connection error: $message",
            expected = false,
            host = "203.0.113.1",
        )
    }

    private fun assertSshPermissionFlag(
        failure: HermesException,
        statusMessage: String,
        expected: Boolean,
        host: String = "100.122.212.68",
    ) {
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            runBlocking(dispatcher) {
                val dir = temp.newFolder()
                val manager = GatewayRegistry.open(dir, InMemoryStore())
                val fake = FakeSshClient()
                fake.failWith = failure
                val model = AppModel(manager = manager, client = fake.proxy, mainDispatcher = dispatcher, ioDispatcher = dispatcher)
                try {
                    model.addGateway(sshGateway("g-ssh", host = host))

                    awaitState(model, "g-ssh") { it is ConnectionState.Failed }
                    assertEquals(ConnectionState.Failed(failure.message ?: failure.toString()), model.stateFor("g-ssh"))
                    assertEquals(expected, model.needsLocalNetworkPermission.value.contains("g-ssh"))
                    assertNull(model.sshPrompts.value["g-ssh"])

                    model.clearLocalNetworkPermissionNeeded("g-ssh")
                    model.apply(BridgeEvent.Connection("g-ssh", ConnectionStatus.Failed(statusMessage)))
                    assertEquals(expected, model.needsLocalNetworkPermission.value.contains("g-ssh"))

                    model.clearLocalNetworkPermissionNeeded("g-ssh")
                    model.apply(BridgeEvent.Connection("g-ssh", ConnectionStatus.Reconnecting(1u, 500uL, statusMessage)))
                    assertEquals(expected, model.needsLocalNetworkPermission.value.contains("g-ssh"))
                } finally {
                    model.close()
                    manager.close()
                }
            }
        } finally {
            dispatcher.close()
        }
    }
}
