// The look of the app: theme, adaptive navigation and shared components. Every opt-in to an
// experimental Material 3 API lives here, so a Material 3 upgrade touches one module.
plugins {
    alias(libs.plugins.android.library)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "tech.route.angelos.android.designsystem"
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }
    defaultConfig {
        minSdk = 35
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildFeatures {
        compose = true
    }
}

dependencies {
    api(platform(libs.compose.bom))
    api(libs.compose.material3)
    api(libs.compose.material3.adaptive)
    implementation(libs.compose.material3.adaptive.navigation.suite)

    testImplementation(libs.junit)
}

// The design tokens and the bot mark's path tables are the core's (core/src/design/tokens.rs,
// core/src/design/bot_mark.rs), written by scripts/generate-design-kit.sh into
// src/main/kotlin/.../generated as plain constants and committed (never edited by hand), so this
// module needs neither the bindings nor the native library. Stale files fail the build, as stale
// bindings fail `:bindings`.
val repoRoot: File = rootDir.resolve("../..").canonicalFile
val checkDesignKit = tasks.register<Exec>("checkDesignKit") {
    description = "Fails if the committed design tokens or bot mark paths differ from what the core generates."
    group = "verification"
    workingDir = repoRoot
    commandLine("bash", "scripts/generate-design-kit.sh", "--check")
    inputs.files(
        repoRoot.resolve("core/src/design/tokens.rs"),
        repoRoot.resolve("core/src/design/bot_mark.rs"),
        repoRoot.resolve("core/src/bin/design-kit.rs"),
        repoRoot.resolve("scripts/generate-design-kit.sh"),
        fileTree("src/main/kotlin/tech/route/angelos/android/designsystem/generated"),
        repoRoot.resolve("apps/ios/Angelos/Model/Generated/MonoTokens.swift"),
        repoRoot.resolve("apps/ios/Angelos/Model/Generated/BotMarkPaths.swift"),
    ).withPathSensitivity(PathSensitivity.RELATIVE)
    val marker = layout.buildDirectory.file("design-kit-check/up-to-date")
    outputs.file(marker)
    doLast { marker.get().asFile.writeText("Design tokens and bot mark paths are up to date.\n") }
}

tasks.named("preBuild") { dependsOn(checkDesignKit) }
