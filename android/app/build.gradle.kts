import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.net.URI
import java.security.MessageDigest
import org.gradle.api.file.ArchiveOperations
import org.gradle.api.file.FileSystemOperations
import org.gradle.process.ExecOperations

plugins {
    alias(libs.plugins.ksp)
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "app.nainote"
    compileSdk { version = release(37) { minorApiLevel = 2 } }
    ndkVersion = "30.0.16248370"
    defaultConfig {
        applicationId = "app.nainote"
        val origin = providers.environmentVariable("NAINOTE_API_ORIGIN").orElse("http://127.0.0.1:3000").get()
        require(URI(origin).let { it.host != null && (it.scheme == "https" || it.host == "127.0.0.1") })
        buildConfigField("String", "API_ORIGIN", "\"${origin.trimEnd('/')}\"")
        ndk { abiFilters += setOf("arm64-v8a", "x86_64") }
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
    buildFeatures { compose = true; buildConfig = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    sourceSets["debug"].assets.directories.add("../../docs/assets")
    sourceSets["debug"].assets.directories.add("../../tests/fixtures/v2/reader")
}

dependencies {
    implementation(libs.jna) { artifact { type = "aar" } }
    implementation(platform(libs.compose.bom))
    implementation(libs.activity.compose)
    implementation(libs.material3)
    implementation(libs.room)
    ksp(libs.roomCompiler)
    implementation(libs.ktor.okhttp)
    implementation(libs.ktor.websockets)
    testImplementation(libs.junit)
    androidTestImplementation(libs.androidx.junit)
    androidTestImplementation(libs.androidx.runner)
    androidTestImplementation(platform(libs.compose.bom))
    androidTestImplementation(libs.compose.test)
}

// Keep the native SDK and all intermediate files outside the source tree.
abstract class BuildPdfium : DefaultTask() {
    @get:Inject abstract val archives: ArchiveOperations
    @get:Inject abstract val files: FileSystemOperations
    @get:Inject abstract val processes: ExecOperations
    @get:Input abstract val revision: Property<String>
    @get:Input abstract val ndkVersion: Property<String>
    @get:Internal abstract val ndk: DirectoryProperty
    @get:Internal abstract val cache: DirectoryProperty
    @get:Internal abstract val offline: Property<Boolean>
    @get:InputFile abstract val bridge: RegularFileProperty
    @get:OutputDirectory abstract val libs: DirectoryProperty
    @get:OutputDirectory abstract val notices: DirectoryProperty

    @TaskAction fun build() {
        val host = when {
            System.getProperty("os.name").startsWith("Windows") -> "windows-x86_64/bin/clang.exe"
            System.getProperty("os.name").startsWith("Mac") -> "darwin-x86_64/bin/clang"
            else -> "linux-x86_64/bin/clang"
        }
        val clang = ndk.file("toolchains/llvm/prebuilt/$host").get().asFile
        fun compile(abi: String, triple: String, cpu: String, assetId: Long, sha256: String) {
            val name = "pdfium-android-$cpu.tgz"
            val archive = cache.file("${revision.get()}/$name").get().asFile
            fun verify(file: File) {
                val digest = MessageDigest.getInstance("SHA-256").digest(file.readBytes())
                check(digest.joinToString("") { "%02x".format(it) } == sha256) { "Invalid PDFium archive: $file" }
            }
            if (!archive.exists()) {
                check(!offline.get()) { "Offline build needs $archive" }
                archive.parentFile.mkdirs()
                val url = "https://api.github.com/repos/bblanchon/pdfium-binaries/releases/assets/$assetId"
                val temp = File.createTempFile(cpu, ".tgz", archive.parentFile)
                try {
                    URI(url).toURL().openConnection().apply {
                        setRequestProperty("Accept", "application/octet-stream")
                        connectTimeout = 30000
                        readTimeout = 120000
                    }.getInputStream().use { input -> temp.outputStream().use { input.copyTo(it) } }
                    verify(temp)
                    Files.move(temp.toPath(), archive.toPath(), StandardCopyOption.REPLACE_EXISTING)
                } finally { temp.delete() }
            }
            verify(archive)
            val sdk = temporaryDir.resolve(cpu)
            files.sync { from(archives.tarTree(archives.gzip(archive))); into(sdk) }
            if (cpu == "arm64") files.sync {
                from(sdk) { include("LICENSE", "licenses/**", "VERSION") }
                into(notices.dir("pdfium"))
            }
            val out = libs.dir(abi).get().asFile.apply { mkdirs() }
            sdk.resolve("lib/libpdfium.so").copyTo(out.resolve("libpdfium.so"), overwrite = true)
            processes.exec {
                commandLine(clang, "--target=${triple}26", "-O2", "-Wall", "-Werror", "-shared", "-fPIC",
                    "-Wl,-z,defs,-z,max-page-size=16384", "-I${sdk.resolve("include")}", bridge.get().asFile,
                    "-L$out", "-lpdfium", "-ljnigraphics", "-o", out.resolve("libnainote_pdf.so"))
            }
        }
        compile("arm64-v8a", "aarch64-linux-android", "arm64", 857447272, "d8112248d71d55a8a6d95377ae3fb9a683fdc795f29577d41c11fc6d9646ff9f")
        compile("x86_64", "x86_64-linux-android", "x64", 857447276, "19d6d72a623590912d43ffddbdc07fc34904d91932c143f2b7829b182a2b9ce0")
    }
}

val buildPdfium = tasks.register<BuildPdfium>("buildPdfium") {
    revision.set("8206")
    ndkVersion.set(android.ndkVersion)
    ndk.set(androidComponents.sdkComponents.ndkDirectory)
    cache.set(gradle.gradleUserHomeDir.resolve("caches/nainote-pdfium"))
    offline.set(gradle.startParameter.isOffline)
    bridge.set(layout.projectDirectory.file("src/main/c/pdfium.c"))
}
androidComponents.onVariants { variant ->
    variant.sources.jniLibs!!.addGeneratedSourceDirectory(buildPdfium, BuildPdfium::libs)
    variant.sources.assets!!.addGeneratedSourceDirectory(buildPdfium, BuildPdfium::notices)
}

// Generate Kotlin from the same unstripped library metadata that ships on both ABIs.
abstract class BuildSharedCore : DefaultTask() {
    @get:Inject abstract val processes: ExecOperations
    @get:InputFiles @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val sources: ConfigurableFileCollection
    @get:Input abstract val ndkVersion: Property<String>
    @get:Internal abstract val ndk: DirectoryProperty
    @get:Internal abstract val workspace: DirectoryProperty
    @get:Internal abstract val offline: Property<Boolean>
    @get:OutputDirectory abstract val libs: DirectoryProperty
    @get:OutputDirectory abstract val bindings: DirectoryProperty

    @TaskAction fun build() {
        val host = when {
            System.getProperty("os.name").startsWith("Windows") -> "windows-x86_64/bin/clang.exe"
            System.getProperty("os.name").startsWith("Mac") -> "darwin-x86_64/bin/clang"
            else -> "linux-x86_64/bin/clang"
        }
        val clang = ndk.file("toolchains/llvm/prebuilt/$host").get().asFile
        val root = workspace.get().asFile
        val target = root.resolve("target")
        val triples = mapOf("aarch64-linux-android" to "arm64-v8a", "x86_64-linux-android" to "x86_64")
        fun cargo(vararg args: String) {
            processes.exec {
                workingDir(root)
                environment("CARGO_TARGET_DIR", target)
                if (offline.get()) environment("CARGO_NET_OFFLINE", "true")
                for (triple in triples.keys) {
                    val prefix = "CARGO_TARGET_${triple.uppercase().replace('-', '_')}"
                    environment("${prefix}_LINKER", clang)
                    environment("${prefix}_RUSTFLAGS", "-C link-arg=--target=${triple}26 -C link-arg=-Wl,-z,max-page-size=16384")
                }
                commandLine("cargo", *args)
            }
        }
        cargo("build", "--locked", "--release", "-p", "shared-core-ffi", "--lib",
            *triples.keys.flatMap { listOf("--target", it) }.toTypedArray())
        fun library(triple: String) = target.resolve("$triple/release/libnainote_core.so")
        cargo("run", "--locked", "-p", "shared-core-ffi", "--features", "bindgen", "--bin", "nainote-bindgen",
            "--", "generate", library(triples.keys.first()).absolutePath, "--language", "kotlin",
            "--no-format", "--out-dir", bindings.get().asFile.absolutePath)
        for ((triple, abi) in triples) {
            library(triple).copyTo(libs.file("$abi/libnainote_core.so").get().asFile, overwrite = true)
        }
    }
}

val buildSharedCore = tasks.register<BuildSharedCore>("buildSharedCore") {
    val root = rootProject.layout.projectDirectory.dir("..")
    workspace.set(root)
    sources.from(root.file("Cargo.lock"), root.file("Cargo.toml"))
    for (crate in listOf("shared-core", "shared-core-ffi")) {
        sources.from(root.dir(crate).asFileTree.matching { include("*.toml", "src/**/*.rs") })
    }
    ndkVersion.set(android.ndkVersion)
    ndk.set(androidComponents.sdkComponents.ndkDirectory)
    offline.set(gradle.startParameter.isOffline)
}
androidComponents.onVariants { variant ->
    variant.sources.jniLibs!!.addGeneratedSourceDirectory(buildSharedCore, BuildSharedCore::libs)
    variant.sources.kotlin!!.addGeneratedSourceDirectory(buildSharedCore, BuildSharedCore::bindings)
}

// Package the same offline typesetter as the browser and desktop. No network at runtime.
abstract class BuildLayout : DefaultTask() {
    @get:Inject abstract val processes: ExecOperations
    @get:Internal abstract val web: DirectoryProperty
    @get:InputFiles abstract val sources: ConfigurableFileCollection
    @get:OutputDirectory abstract val assets: DirectoryProperty

    @TaskAction fun build() {
        processes.exec {
            workingDir(web)
            val pnpm = if (System.getProperty("os.name").startsWith("Windows")) "pnpm.cmd" else "pnpm"
            commandLine(pnpm, "exec", "vite", "build", "--mode", "android", "--emptyOutDir",
                "--outDir", assets.dir("layout").get().asFile.absolutePath)
        }
    }
}
val buildLayout = tasks.register<BuildLayout>("buildLayout") {
    web.set(rootProject.layout.projectDirectory.dir("../web"))
    sources.from(web.get().asFileTree.matching {
        include("src/**", "layout.html", "editor.html", "vite.config.ts", "package.json", "pnpm-lock.yaml")
    })
    assets.set(layout.buildDirectory.dir("generated/layoutAssets"))
}
androidComponents.onVariants { variant ->
    variant.sources.assets!!.addGeneratedSourceDirectory(buildLayout, BuildLayout::assets)
}
