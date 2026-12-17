import groovy.json.JsonSlurper

pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

/** `cargo` from the environment, else rustup's default location. */
val cargo: String = System.getenv("CARGO")
    ?: File(System.getProperty("user.home"), ".cargo/bin/cargo").takeIf { it.canExecute() }?.path
    ?: "cargo"

/**
 * The local Maven repository inside the `rustls-platform-verifier-android` crate, which carries
 * the verifier's Kotlin half (the crate's README, "Gradle Setup"). Cargo knows where the crate
 * Cargo.lock pins was unpacked.
 */
val rustlsPlatformVerifierRepository: File = run {
    val metadata = providers.exec {
        commandLine(
            cargo, "metadata", "--format-version", "1", "--locked",
            "--filter-platform", "aarch64-linux-android", "--no-default-features", "--features", "tls-rustls",
            "--manifest-path", File(rootDir, "../../core/Cargo.toml").canonicalPath,
        )
    }.standardOutput.asText.get()
    @Suppress("UNCHECKED_CAST")
    val packages = (JsonSlurper().parseText(metadata) as Map<String, Any>)["packages"] as List<Map<String, Any>>
    val manifest = packages.single { it["name"] == "rustls-platform-verifier-android" }["manifest_path"] as String
    File(File(manifest).parentFile, "maven")
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
        // Group `rustls` comes from the crate's directory and from nowhere else: no other
        // repository is ever asked for it.
        exclusiveContent {
            forRepository {
                maven {
                    name = "rustlsPlatformVerifier"
                    url = uri(rustlsPlatformVerifierRepository)
                    // Its POM says `packaging aar`.
                    metadataSources { mavenPom() }
                }
            }
            filter { includeGroup("rustls") }
        }
        // Bare Kit (QuickJS) is published on JitPack only; `exclusiveContent` guarantees JitPack
        // is never queried for any other dependency, and `gradle/verification-metadata.xml` pins
        // the exact SHA-256 checksum of every Bare Kit artifact.
        exclusiveContent {
            forRepository {
                maven {
                    name = "jitpack"
                    url = uri("https://jitpack.io")
                }
            }
            filter { includeGroup("com.github.holepunchto.bare-kit-kotlin") }
        }
    }
}

rootProject.name = "angelos"

include(":bindings", ":model", ":testing", ":designsystem", ":app")
