package tech.route.angelos.android.testing

import java.io.File
import java.util.concurrent.TimeUnit

/**
 * `tools/fake-gateway` as a child process on a free loopback port: the core's own test fake
 * (`core/tests/support/fake.rs`), which checks every frame it receives against the gateway
 * contract. [close] stops it and fails if it saw a frame the contract does not allow.
 *
 * The binary comes from `:testing:cargoHostBuild`; test tasks pass its path in the
 * `angelos.fakeGateway` system property.
 */
class FakeGatewayProcess private constructor(private val process: Process) : AutoCloseable {
    /** The socket URL, `ws://127.0.0.1:<port>/api/ws`. Any session token is accepted. */
    val endpoint: String = readEndpoint()

    private fun readEndpoint(): String {
        val reader = process.inputStream.bufferedReader()
        while (true) {
            val line = reader.readLine() ?: error("fake-gateway exited before listening: ${stderr()}")
            line.removePrefix("listening ").takeIf { it != line && it.startsWith("ws://") }?.let { return it }
        }
    }

    private fun stderr(): String = process.errorStream.bufferedReader().readText().trim()

    /** Closes the fake's standard input, which stops it, then checks how it ended. */
    override fun close() {
        process.outputStream.close()
        if (!process.waitFor(STOP_TIMEOUT_SECONDS, TimeUnit.SECONDS)) {
            process.destroyForcibly()
            error("fake-gateway did not stop within $STOP_TIMEOUT_SECONDS s")
        }
        check(process.exitValue() == 0) { "fake-gateway: ${stderr()}" }
    }

    companion object {
        private const val STOP_TIMEOUT_SECONDS = 10L

        fun start(port: Int = 0): FakeGatewayProcess {
            val binary = System.getProperty("angelos.fakeGateway")
                ?.let(::File)
                ?.takeIf { it.canExecute() }
                ?: error("set angelos.fakeGateway to the fake-gateway binary (Gradle does: :testing:cargoHostBuild)")
            val process = ProcessBuilder(binary.path, "--port", port.toString(), "--until-stdin-closes").start()
            return try {
                FakeGatewayProcess(process)
            } catch (e: Throwable) {
                process.destroyForcibly()
                throw e
            }
        }
    }
}
