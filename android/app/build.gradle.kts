import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.net.URI
import java.security.MessageDigest
import org.gradle.api.file.ArchiveOperations
import org.gradle.api.file.FileSystemOperations
import org.gradle.process.ExecOperations

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "app.nainote"
    compileSdk = 36
    ndkVersion = "28.2.13676358"
    defaultConfig {
        applicationId = "app.nainote"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
    buildFeatures { compose = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    sourceSets["debug"].assets.directories.add("../../docs/assets")
    sourceSets["debug"].assets.directories.add("../../tests/fixtures/v2/reader")
}

dependencies {
    implementation(libs.activity.compose)
    implementation(libs.material3)
    implementation(libs.room)
    implementation(libs.ktor.okhttp)
    implementation(libs.ktor.websockets)
    testImplementation(libs.junit)
    androidTestImplementation(libs.androidx.junit)
    androidTestImplementation(libs.androidx.runner)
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
        compile("armeabi-v7a", "armv7a-linux-androideabi", "arm", 857447269, "eaa5d74d15dd9f23c9b3cff1e143bfb4b408b89dde93e7287d962dd02a83dbe8")
        compile("x86", "i686-linux-android", "x86", 857447281, "90b18e06b72da48b1e34c7229dda849a48808825dd0e53317cdd6e264ba4a86a")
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
