import org.jetbrains.kotlin.gradle.dsl.JvmTarget

// Test-only support for the JVM modules: the fake gateway as a child process, and the host build
// of the core that JVM tests load.
plugins {
    alias(libs.plugins.kotlin.jvm)
}

java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}

kotlin {
    compilerOptions { jvmTarget = JvmTarget.JVM_17 }
}

// The core for the host JVM, built as the app builds it (`tls-rustls`, so it links no OpenSSL; the
// code view's grammars, `code-langs`, named with its package as fake-gateway has no such feature),
// and tools/fake-gateway, into a target directory of their own so the default-feature host build
// in target/debug (Swift harness, bindings scripts) is left alone. Test tasks depend on this.
val repoRoot: File = rootDir.resolve("../..").canonicalFile
val cargo: String = System.getenv("CARGO")
    ?: File(System.getProperty("user.home"), ".cargo/bin/cargo").takeIf { it.canExecute() }?.path
    ?: "cargo"
tasks.register<Exec>("cargoHostBuild") {
    description = "Builds the host core library (tls-rustls) and tools/fake-gateway for JVM tests."
    workingDir = repoRoot
    commandLine(
        cargo, "build", "--locked", "-p", "hermes-core", "-p", "fake-gateway",
        "--no-default-features", "--features", "tls-rustls,hermes-core/code-langs", "--target-dir", "target/jvm",
    )
    inputs.files(
        fileTree(repoRoot.resolve("core")) { include("src/**", "queries/**", "tests/support/**", "Cargo.toml") },
        fileTree(repoRoot.resolve("tools/fake-gateway")) { include("src/**", "Cargo.toml") },
        // The contract the fake includes (`include_str!` in core/tests/support/contract.rs).
        fileTree(repoRoot.resolve("protocol")),
        repoRoot.resolve("Cargo.toml"),
        repoRoot.resolve("Cargo.lock"),
    ).withPathSensitivity(PathSensitivity.RELATIVE)
    outputs.files(
        repoRoot.resolve("target/jvm/debug/${System.mapLibraryName("hermes_core")}"),
        repoRoot.resolve("target/jvm/debug/fake-gateway"),
    )
}
