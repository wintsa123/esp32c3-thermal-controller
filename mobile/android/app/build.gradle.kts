plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val updateUrl = providers.gradleProperty("updateManifestUrl").orElse("").get()
val updateKey = providers.gradleProperty("updatePublicKey").orElse("").get()
val webRevision = providers.gradleProperty("webRevision").orElse("13").get().toInt()
require(updateUrl.isEmpty() == updateKey.isEmpty()) { "Configure both updateManifestUrl and updatePublicKey." }
require(updateUrl.isEmpty() || updateUrl.matches(Regex("https://[A-Za-z0-9._:/-]+/manifest\\.json"))) { "Invalid updateManifestUrl." }
require(updateKey.matches(Regex("[A-Za-z0-9+/=]*")) && webRevision > 0) { "Invalid updatePublicKey or webRevision." }

android {
    namespace = "com.thermocontrol.mobile"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.thermocontrol.mobile"
        minSdk = 26
        targetSdk = 35
        versionCode = 13
        versionName = "1.1.12"
        buildConfigField("String", "UPDATE_MANIFEST_URL", "\"$updateUrl\"")
        buildConfigField("String", "UPDATE_PUBLIC_KEY", "\"$updateKey\"")
        buildConfigField("int", "WEB_REVISION", webRevision.toString())
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { buildConfig = true }
    sourceSets["main"].assets.srcDir("../../web")
}
