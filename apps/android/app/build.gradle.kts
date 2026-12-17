import java.io.ByteArrayOutputStream
import javax.inject.Inject

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

val signReleaseWithDebugKey: Boolean =
    providers.gradleProperty("angelos.signReleaseWithDebugKey").map(String::toBoolean).getOrElse(false)

android {
    namespace = "tech.route.angelos.android"
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }
    // r28 and later link 16 KB-aligned by default (ANDROID-PLAN §3.8); cargo-ndk uses this one.
    ndkVersion = "30.0.16248370"

    defaultConfig {
        // The Kotlin package and Gradle namespace are the same as the installed id.
        // The installed id is the Google Play package name: it cannot change after the first upload.
        applicationId = "tech.route.angelos.android"
        minSdk = 35
        targetSdk = 37
        // Bump both for every distributed APK; About and Android App info show versionName.
        versionCode = 56
        versionName = "0.2.26"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        // Devices, and the emulator and Chromebooks. No 32-bit ABI (ANDROID-PLAN §3.8).
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            // Releases are signed with a key the owner holds, outside this repository, so the
            // release APK comes out unsigned. Only when asked (`-Pangelos.signReleaseWithDebugKey=true`)
            // does it carry the debug key, so the R8 build can be installed for a start check.
            if (signReleaseWithDebugKey) {
                signingConfig = signingConfigs.getByName("debug")
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
    }

    packaging {
        // Native libraries stay uncompressed and page-aligned in the APK.
        jniLibs { useLegacyPackaging = false }
    }

    testOptions {
        unitTests { isIncludeAndroidResources = true }
    }

    lint {
        abortOnError = true
        warningsAsErrors = true
        checkDependencies = true
    }
}

/**
 * `cargo ndk`: the core as `libhermes_core.so` for each ABI, with rustls (ANDROID-PLAN §3.7–3.8)
 * and every code view grammar (`code-langs`, core/Cargo.toml; about 16 MB per ABI).
 * Only the cdylib is built (`rustc --lib --crate-type cdylib`), with the `android` Cargo profile
 * (root `Cargo.toml`). Both variants take that optimised profile (an unoptimised `.so` is hundreds
 * of megabytes), so the second variant only copies what the first built.
 */
abstract class CargoNdk : DefaultTask() {
    @get:Inject
    abstract val execOperations: ExecOperations

    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val rustSources: ConfigurableFileCollection

    @get:Input
    abstract val abis: ListProperty<String>

    @get:Input
    abstract val platform: Property<Int>

    @get:Input
    abstract val ndkVersion: Property<String>

    @get:Internal
    abstract val ndkDirectory: DirectoryProperty

    @get:Internal
    abstract val workspace: DirectoryProperty

    @get:Input
    abstract val cargo: Property<String>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun build() {
        val out = outputDir.get().asFile
        out.deleteRecursively()
        out.mkdirs()
        execOperations.exec {
            workingDir = workspace.get().asFile
            environment("ANDROID_NDK_HOME", ndkDirectory.get().asFile.path)
            commandLine(
                buildList {
                    addAll(listOf(cargo.get(), "ndk", "--platform", platform.get().toString()))
                    abis.get().forEach { addAll(listOf("-t", it)) }
                    addAll(listOf("-o", out.path, "rustc", "--lib", "--crate-type", "cdylib"))
                    addAll(listOf("--profile", "android", "--locked", "-p", "hermes-core"))
                    addAll(listOf("--no-default-features", "--features", "tls-rustls,code-langs"))
                },
            )
        }
    }
}

/**
 * Builds the shared Bare Kit P2P worklet bundle (`assets/p2p-worklet.bundle`) and links its
 * Android native addons (`jniLibs/{arm64-v8a,x86_64}/lib*.so`) via `scripts/build-p2p-worklet.sh`.
 */
abstract class BuildP2pWorklet : DefaultTask() {
    @get:Inject
    abstract val execOperations: ExecOperations

    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val workletSources: ConfigurableFileCollection

    @get:Internal
    abstract val workspace: DirectoryProperty

    @get:OutputDirectory
    abstract val assetsOutputDir: DirectoryProperty

    @get:OutputDirectory
    abstract val jniLibsOutputDir: DirectoryProperty

    // `libudx-native` is a C++ addon that NEEDs `libc++_shared.so`; without it in the APK the
    // worklet's `linked:libudx-native.*.so` dlopen fails and P2P never connects.
    @get:Internal
    abstract val ndkDirectory: DirectoryProperty

    @TaskAction
    fun build() {
        val assetsDir = assetsOutputDir.get().asFile
        val jniDir = jniLibsOutputDir.get().asFile
        assetsDir.deleteRecursively()
        assetsDir.mkdirs()
        jniDir.deleteRecursively()
        jniDir.mkdirs()
        execOperations.exec {
            workingDir = workspace.get().asFile
            commandLine(
                "bash",
                workspace.get().asFile.resolve("scripts/build-p2p-worklet.sh").path,
                "--target", "android",
                "--out-bundle", assetsDir.resolve("p2p-worklet.bundle").path,
                "--out-addons", jniDir.path,
            )
        }
        val prebuiltDir = ndkDirectory.get().asFile.resolve("toolchains/llvm/prebuilt")
        val sysrootLib = prebuiltDir.listFiles()?.firstOrNull { it.isDirectory }
            ?.resolve("sysroot/usr/lib")
            ?: throw GradleException("Could not find the NDK host prebuilt under ${prebuiltDir.path}")
        val triples = mapOf("arm64-v8a" to "aarch64-linux-android", "x86_64" to "x86_64-linux-android")
        jniDir.listFiles { f -> f.isDirectory }.orEmpty().forEach { abiDir ->
            val triple = triples[abiDir.name] ?: throw GradleException("unexpected addon ABI: ${abiDir.name}")
            val stl = sysrootLib.resolve("$triple/libc++_shared.so")
            if (!stl.isFile) throw GradleException("missing NDK libc++_shared.so: $stl")
            stl.copyTo(abiDir.resolve("libc++_shared.so"), overwrite = true)
        }
    }
}

/**
 * Verifies every `DT_NEEDED` entry of every merged native `.so` resolves at runtime: either another
 * `.so` packaged for the same ABI, or a platform library the NDK exposes at `minSdk`
 * (the `.so` stubs in `sysroot/usr/lib/<triple>/<minSdk>`). A miss here means Android's dlopen fails on device,
 * e.g. Bare's `linked:libudx-native.*.so` addon without `libc++_shared.so`.
 */
abstract class VerifyNativeLibDependencies : DefaultTask() {
    @get:Inject
    abstract val execOperations: ExecOperations

    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val nativeLibDirs: ConfigurableFileCollection

    @get:Input
    abstract val abis: ListProperty<String>

    @get:Input
    abstract val minSdk: Property<Int>

    @get:Internal
    abstract val ndkDirectory: DirectoryProperty

    @TaskAction
    fun verify() {
        val host = ndkDirectory.get().asFile.resolve("toolchains/llvm/prebuilt").listFiles()
            ?.firstOrNull { it.isDirectory }
            ?: throw GradleException("Could not find the NDK host prebuilt under ${ndkDirectory.get().asFile}")
        val readelf = listOf(host.resolve("bin/llvm-readelf"), host.resolve("bin/llvm-readelf.exe"))
            .firstOrNull { it.isFile && it.canExecute() }
            ?: throw GradleException("Could not find llvm-readelf under ${host.path}")
        val triples = mapOf("arm64-v8a" to "aarch64-linux-android", "x86_64" to "x86_64-linux-android")
        val neededRegex = Regex("""\(NEEDED\)\s+Shared library: \[(.+)]""")

        val failures = mutableListOf<String>()
        for (abi in abis.get()) {
            val triple = triples[abi] ?: throw GradleException("unexpected ABI: $abi")
            val platformDir = host.resolve("sysroot/usr/lib/$triple/${minSdk.get()}")
            // The libc++ stubs there are link-time only; apps must ship libc++_shared.so themselves.
            val platformLibs = platformDir.listFiles { f -> f.extension == "so" }.orEmpty()
                .map { it.name }.toSet() - setOf("libc++.so", "libstdc++.so")
            if (platformLibs.isEmpty()) throw GradleException("No NDK platform libraries under ${platformDir.path}")
            val sos = nativeLibDirs.files.map { it.resolve(abi) }.filter { it.isDirectory }
                .flatMap { d -> d.walkTopDown().filter { it.isFile && it.extension == "so" }.toList() }
            if (sos.isEmpty()) throw GradleException("No merged .so files found for ABI '$abi'.")
            val packaged = sos.map { it.name }.toSet()
            for (so in sos.sortedBy { it.name }) {
                val stdout = ByteArrayOutputStream()
                execOperations.exec {
                    commandLine(readelf.path, "-d", so.path)
                    standardOutput = stdout
                }
                neededRegex.findAll(stdout.toString()).map { it.groupValues[1] }
                    .filter { it !in packaged && it !in platformLibs }
                    .forEach { failures.add("$abi/${so.name} needs $it, which is neither packaged nor an API ${minSdk.get()} platform library") }
            }
        }
        if (failures.isNotEmpty()) {
            throw GradleException("Unresolved native library dependencies:\n" + failures.joinToString("\n"))
        }
        logger.lifecycle("Verified native DT_NEEDED dependencies resolve for ${abis.get().joinToString()}.")
    }
}

/**
 * Verifies every merged native `.so` has all ELF `LOAD` program headers aligned to >= 16 KB
 * (`0x4000`) using the NDK's `llvm-readelf` (Android 15+ 16 KB page-size requirement, Item I).
 */
abstract class Verify16KbPageAlignment : DefaultTask() {
    @get:Inject
    abstract val execOperations: ExecOperations

    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val nativeLibDirs: ConfigurableFileCollection

    @get:Input
    abstract val abis: ListProperty<String>

    @get:Internal
    abstract val ndkDirectory: DirectoryProperty

    @TaskAction
    fun verify() {
        val ndkDir = ndkDirectory.get().asFile
        val prebuiltDir = ndkDir.resolve("toolchains/llvm/prebuilt")
        val readelf = prebuiltDir.listFiles()
            ?.firstOrNull { it.isDirectory }
            ?.let { host ->
                listOf(host.resolve("bin/llvm-readelf"), host.resolve("bin/llvm-readelf.exe"))
                    .firstOrNull { it.isFile && it.canExecute() }
            }
            ?: throw GradleException("Could not find llvm-readelf under ${prebuiltDir.path}")

        val targetAbis = abis.get()
        val soFiles = mutableListOf<File>()
        for (abi in targetAbis) {
            val abiSos = nativeLibDirs.files
                .map { it.resolve(abi) }
                .filter { it.isDirectory }
                .flatMap { abiDir -> abiDir.walkTopDown().filter { it.isFile && it.extension == "so" }.toList() }
                .sortedBy { it.path }
            if (abiSos.isEmpty()) {
                throw GradleException("No merged .so files found for ABI '$abi' to check for 16 KB ELF alignment.")
            }
            soFiles.addAll(abiSos)
        }

        val failures = mutableListOf<String>()
        val loadRegex = Regex("""^\s*LOAD\s+.*?\s+(0x[0-9a-fA-F]+)\s*$""")
        for (so in soFiles) {
            val stdout = ByteArrayOutputStream()
            val stderr = ByteArrayOutputStream()
            val res = execOperations.exec {
                commandLine(readelf.path, "-l", so.path)
                standardOutput = stdout
                errorOutput = stderr
                isIgnoreExitValue = true
            }
            if (res.exitValue != 0) {
                failures.add("${so.name}: llvm-readelf exited ${res.exitValue}: ${stderr.toString().trim()}")
                continue
            }
            val aligns = stdout.toString()
                .lineSequence()
                .mapNotNull { line -> loadRegex.find(line)?.groupValues?.get(1) }
                .toList()
            if (aligns.isEmpty()) {
                failures.add("${so.path}: no ELF LOAD segments found")
                continue
            }
            for (hex in aligns) {
                val align = hex.removePrefix("0x").removePrefix("0X").toLong(16)
                if (align < 0x4000L || (align % 0x4000L) != 0L) {
                    failures.add("${so.path}: LOAD segment Align=$hex (< 0x4000)")
                }
            }
        }
        if (failures.isNotEmpty()) {
            throw GradleException(
                "16 KB ELF alignment check failed for ${failures.size} segment(s):\n" +
                    failures.joinToString("\n"),
            )
        }
        logger.lifecycle("Verified 16 KB ELF LOAD alignment (>= 0x4000) across ${soFiles.size} merged .so files.")
    }
}

val repoRoot: File = rootDir.resolve("../..").canonicalFile
val cargoPath: String = System.getenv("CARGO")
    ?: File(System.getProperty("user.home"), ".cargo/bin/cargo").takeIf { it.canExecute() }?.path
    ?: "cargo"

androidComponents {
    onVariants { variant ->
        val name = variant.name.replaceFirstChar(Char::uppercase)
        val cargoNdk = tasks.register<CargoNdk>("cargoNdk$name") {
            description = "Builds libhermes_core.so for the $name variant's ABIs with cargo-ndk."
            rustSources.from(
                fileTree(repoRoot.resolve("core")) { include("src/**", "queries/**", "Cargo.toml") },
                repoRoot.resolve("Cargo.toml"),
                repoRoot.resolve("Cargo.lock"),
            )
            abis.set(listOf("arm64-v8a", "x86_64"))
            platform.set(35)
            ndkVersion.set(android.ndkVersion)
            ndkDirectory.set(sdkComponents.ndkDirectory)
            workspace.set(repoRoot)
            cargo.set(cargoPath)
            outputDir.set(layout.buildDirectory.dir("rustJniLibs/${variant.name}"))
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(cargoNdk, CargoNdk::outputDir)

        val buildP2pWorklet = tasks.register<BuildP2pWorklet>("buildP2pWorklet$name") {
            description = "Packs p2p-worklet.bundle and links Android native addons for the $name variant."
            workletSources.from(
                fileTree(repoRoot.resolve("p2p-worklet")) {
                    include("src/**", "package.json", "package-lock.json")
                },
                repoRoot.resolve("scripts/build-p2p-worklet.sh"),
            )
            workspace.set(repoRoot)
            ndkDirectory.set(sdkComponents.ndkDirectory)
            assetsOutputDir.set(layout.buildDirectory.dir("p2pWorkletAssets/${variant.name}"))
            jniLibsOutputDir.set(layout.buildDirectory.dir("p2pWorkletJniLibs/${variant.name}"))
        }
        variant.sources.assets?.addGeneratedSourceDirectory(buildP2pWorklet, BuildP2pWorklet::assetsOutputDir)
        variant.sources.jniLibs?.addGeneratedSourceDirectory(buildP2pWorklet, BuildP2pWorklet::jniLibsOutputDir)

        val verify16Kb = tasks.register<Verify16KbPageAlignment>("verify16KbPageAlignment$name") {
            description = "Verifies every merged .so for the $name variant is 16 KB ELF page-aligned."
            group = "verification"
            dependsOn("merge${name}NativeLibs")
            nativeLibDirs.from(
                layout.buildDirectory.dir("intermediates/merged_native_libs/${variant.name}/merge${name}NativeLibs/out/lib"),
            )
            abis.set(listOf("arm64-v8a", "x86_64"))
            ndkDirectory.set(sdkComponents.ndkDirectory)
        }
        val verifyNativeDeps = tasks.register<VerifyNativeLibDependencies>("verifyNativeLibDependencies$name") {
            description = "Verifies every merged .so for the $name variant has all DT_NEEDED libraries available."
            group = "verification"
            dependsOn("merge${name}NativeLibs")
            nativeLibDirs.from(
                layout.buildDirectory.dir("intermediates/merged_native_libs/${variant.name}/merge${name}NativeLibs/out/lib"),
            )
            abis.set(listOf("arm64-v8a", "x86_64"))
            minSdk.set(variant.minSdk.apiLevel)
            ndkDirectory.set(sdkComponents.ndkDirectory)
        }
        tasks.configureEach {
            if (this.name == "assemble$name" || this.name == "bundle$name") {
                finalizedBy(verify16Kb, verifyNativeDeps)
            }
        }
        if (variant.name == "debug") {
            tasks.named("check") { dependsOn(verify16Kb, verifyNativeDeps) }
        }
    }
}

val hostTarget: File = rootDir.resolve("../../target/jvm/debug").canonicalFile
tasks.withType<Test>().configureEach {
    dependsOn(":testing:cargoHostBuild")
    systemProperty("jna.library.path", hostTarget.path)
}

dependencies {
    implementation(project(":model"))
    implementation(project(":designsystem"))
    // JNA as an AAR: its classes plus libjnidispatch.so for each ABI. The JVM modules compile
    // against the jar instead.
    implementation(variantOf(libs.jna) { artifactType("aar") })
    // The Kotlin half of the TLS verifier, reached from Rust through JNI.
    implementation(libs.rustls.platform.verifier)
    // Bare Kit (QuickJS) runtime for the native P2P HyperDHT worklet (N1).
    implementation(libs.bare.kit.kotlin.quickjs)
    // Pure-Java QR decoder + CameraX Compose viewfinder & ImageAnalysis (D8, no Play Services).
    implementation(libs.zxing.core)
    implementation(libs.androidx.camera.core)
    implementation(libs.androidx.camera.camera2)
    implementation(libs.androidx.camera.lifecycle)
    implementation(libs.androidx.camera.compose)

    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.navigation3.runtime)
    implementation(libs.androidx.navigation3.ui)
    implementation(libs.androidx.browser)
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.material.icons.core)

    testImplementation(libs.junit)
    testImplementation(libs.robolectric)
    testImplementation(libs.jna)
    testImplementation(platform(libs.compose.bom))
    testImplementation(libs.compose.ui.test.junit4)

    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.androidx.test.runner)
}
