import java.util.Properties

plugins {
    id("com.android.application") version "8.11.2"
}

android {
    namespace = "dev.relay.ssh"
    compileSdk = 36
    buildToolsVersion = "36.0.0"
    defaultConfig {
        applicationId = "dev.relay.ssh"
        minSdk = 26
        targetSdk = 35
        versionCode = 10
        versionName = "0.1.9"
        val updates = file("update-url.txt").readText().trim()
        require(Regex("https://[a-zA-Z0-9.-]+(:[0-9]+)?/d/[A-Za-z0-9_-]+/").matches(updates))
        buildConfigField("String", "UPDATE_BASE", "\"${updates}\"")
        val models = file("model-url.txt").readText().trim()
        require(models != updates && models.substringBefore("/d/") == updates.substringBefore("/d/") &&
                Regex("https://[a-zA-Z0-9.-]+(:[0-9]+)?/d/[A-Za-z0-9_-]+/").matches(models))
        buildConfigField("String", "MODEL_BASE", "\"${models}\"")
    }
    androidResources.noCompress += "zip"
    buildFeatures.buildConfig = true
    sourceSets.getByName("main") {
        manifest.srcFile("AndroidManifest.xml")
        java.setSrcDirs(listOf("java"))
        jniLibs.setSrcDirs(listOf("jniLibs"))
        assets.setSrcDirs(listOf("assets"))
        res.setSrcDirs(listOf("res"))
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    packaging.resources.excludes += setOf(
        "META-INF/versions/*/OSGI-INF/MANIFEST.MF",
        "META-INF/versions/*/module-info.class"
    )
    val signingFile = file(".signing/signing.properties")
    if (signingFile.exists()) {
        val credentials = Properties().apply { signingFile.inputStream().use { load(it) } }
        val personal = signingConfigs.create("personal") {
            storeFile = file(".signing/relay.jks")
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
