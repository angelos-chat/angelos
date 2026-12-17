import javax.inject.Inject
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

// The app's state and rules, mirroring apps/ios/Angelos/Model/. Plain Kotlin/JVM with
// no android.*, so it builds and is tested on a Linux host against the host-built core.
plugins {
    alias(libs.plugins.kotlin.jvm)
    // So the app's lint (checkDependencies) analyses this module's sources too.
    alias(libs.plugins.android.lint)
}

java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}

kotlin {
    compilerOptions { jvmTarget = JvmTarget.JVM_17 }
}

dependencies {
    api(project(":bindings"))
    api(libs.kotlinx.coroutines.core)
    compileOnly(libs.jna)

    testImplementation(project(":testing"))
    testImplementation(libs.junit)
    testImplementation(libs.bare.kit.kotlin.quickjs)
    testRuntimeOnly(libs.jna)
}

abstract class BuildJvmP2pWorklet : DefaultTask() {
    @get:Inject
    abstract val execOperations: ExecOperations

    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val workletSources: ConfigurableFileCollection

    @get:Internal
    abstract val workspace: DirectoryProperty

    @get:OutputFile
    abstract val outputBundle: RegularFileProperty

    @get:OutputDirectory
    abstract val outputAddonsDir: DirectoryProperty

    @TaskAction
    fun build() {
        val out = outputBundle.get().asFile
        val addons = outputAddonsDir.get().asFile
        out.parentFile.mkdirs()
        addons.deleteRecursively()
        addons.mkdirs()
        execOperations.exec {
            workingDir = workspace.get().asFile
            commandLine(
                "bash",
                workspace.get().asFile.resolve("scripts/build-p2p-worklet.sh").path,
                "--target", "linux-jvm",
                "--out-bundle", out.path,
                "--out-addons", addons.path,
            )
        }
    }
}

val repoRoot: File = rootDir.resolve("../..").canonicalFile
val buildJvmP2pWorklet = tasks.register<BuildJvmP2pWorklet>("buildJvmP2pWorklet") {
    description = "Packs p2p-worklet.bundle (linux-x64, linked) and links native addons for JVM Bare Kit tests."
    workletSources.from(
        fileTree(repoRoot.resolve("p2p-worklet")) {
            include("src/**", "package.json", "package-lock.json")
        },
        repoRoot.resolve("scripts/build-p2p-worklet.sh"),
    )
    workspace.set(repoRoot)
    outputBundle.set(layout.buildDirectory.file("p2pWorkletJvm/p2p-worklet.bundle"))
    outputAddonsDir.set(layout.buildDirectory.dir("p2pWorkletJvmAddons"))
}

val hostTarget: File = rootDir.resolve("../../target/jvm/debug").canonicalFile
tasks.test {
    dependsOn(":testing:cargoHostBuild")
    // Keep `:model:test` independent of Node/npm and linux-x64 Bare Kit binaries (Item H).
    exclude("**/BareKitQuickJsSmokeTest.class")
    systemProperty("jna.library.path", hostTarget.path)
    systemProperty("angelos.fakeGateway", hostTarget.resolve("fake-gateway").path)
}

tasks.register<Test>("testBareKitQuickJs") {
    description = "Runs the real Bare Kit QuickJS worklet smoke test (requires Node + linux-x64)."
    group = "verification"
    testClassesDirs = sourceSets.test.get().output.classesDirs
    classpath = sourceSets.test.get().runtimeClasspath
    include("**/BareKitQuickJsSmokeTest.class")
    dependsOn(":testing:cargoHostBuild", buildJvmP2pWorklet)
    systemProperty("jna.library.path", hostTarget.path)
    systemProperty("angelos.fakeGateway", hostTarget.resolve("fake-gateway").path)
    systemProperty("angelos.p2pWorkletBundle", buildJvmP2pWorklet.get().outputBundle.get().asFile.path)
    val addonLibDir = buildJvmP2pWorklet.get().outputAddonsDir.get().asFile.resolve("lib").path
    val existingLd = System.getenv("LD_LIBRARY_PATH").orEmpty()
    environment("LD_LIBRARY_PATH", if (existingLd.isEmpty()) addonLibDir else "$addonLibDir:$existingLd")
}
