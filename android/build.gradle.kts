import java.util.Properties

plugins {
    id("com.android.application") version "8.11.2"
}

apply(from = "native.gradle.kts")

val releaseFiles = rootProject.file("releases/android")
val signingDirectory = rootProject.file(".signing")
val repository = releaseFiles.resolve("repository.txt").readText().trim()
require(repository.matches(Regex("[A-Za-z0-9-]+/[A-Za-z0-9_-][A-Za-z0-9._-]*")))
val releases = "https://github.com/$repository/releases"

android {
    namespace = "io.pico.android"
    compileSdk = 36
    buildToolsVersion = "36.0.0"
    defaultConfig {
        applicationId = "io.pico.android"
        minSdk = 26
        targetSdk = 35
        versionCode = 63
        versionName = "0.1.62"
        buildConfigField("String", "RELEASES", "\"$releases/\"")
    }
    androidResources.noCompress += "zip"
    buildFeatures.buildConfig = true
    sourceSets.getByName("main") {
        jniLibs.setSrcDirs(listOf(layout.buildDirectory.dir("generated/jniLibs")))
        // Augment src/main/assets without copying shared fonts or server builds.
        assets.srcDirs(rootProject.file("shared/assets"), rootProject.file("server/assets"))
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    // Termux needs an executable APK-owned path for the signed PTY bridge.
    packaging.jniLibs.useLegacyPackaging = true
    // Native builders strip their own binaries. Package the exact verified bytes.
    packaging.jniLibs.keepDebugSymbols += "**/*.so"
    packaging.resources.excludes += setOf(
        "META-INF/versions/*/OSGI-INF/MANIFEST.MF",
        "META-INF/versions/*/module-info.class"
    )
    val signingFile = signingDirectory.resolve("signing.properties")
    if (signingFile.exists()) {
        val credentials = Properties().apply { signingFile.inputStream().use { load(it) } }
        val personal = signingConfigs.create("personal") {
            storeFile = signingDirectory.resolve("relay.jks")
            keyAlias = "relay"
            storePassword = credentials.getProperty("password")
            keyPassword = credentials.getProperty("password")
        }
        buildTypes.getByName("release").signingConfig = personal
    }
}

dependencies {
    // Only FileProvider and its core helpers are used by this Java application.
    implementation("androidx.core:core:1.13.1") { isTransitive = false }
    implementation(fileTree("libs") { include("*.jar") })
}
