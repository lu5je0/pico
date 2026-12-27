import java.util.Properties

plugins {
    id("com.android.application") version "8.11.2"
}

val releaseFiles = rootProject.file("releases/android")
val signingDirectory = rootProject.file(".signing")
val downloadUrl = Regex("https://[a-zA-Z0-9.-]+(:[0-9]+)?/d/[A-Za-z0-9_-]+/")

android {
    namespace = "dev.relay.ssh"
    compileSdk = 36
    buildToolsVersion = "36.0.0"
    defaultConfig {
        applicationId = "dev.relay.ssh"
        minSdk = 26
        targetSdk = 35
        versionCode = 12
        versionName = "0.1.11"
        val updates = releaseFiles.resolve("update-url.txt").readText().trim()
        require(downloadUrl.matches(updates))
        buildConfigField("String", "UPDATE_BASE", "\"${updates}\"")
        val models = releaseFiles.resolve("model-url.txt").readText().trim()
        require(models != updates && models.substringBefore("/d/") == updates.substringBefore("/d/") &&
                downloadUrl.matches(models))
        buildConfigField("String", "MODEL_BASE", "\"${models}\"")
    }
    androidResources.noCompress += "zip"
    buildFeatures.buildConfig = true
    sourceSets.getByName("main") {
        // Augment src/main/assets without copying shared fonts or server builds.
        assets.srcDirs(rootProject.file("shared/assets"), rootProject.file("server/assets"))
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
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
