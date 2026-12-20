buildscript {
    if (project.findProperty("peerSkipRoborazzi")?.toString() != "true") {
        repositories {
            mavenCentral()
        }
        val tomlText = project.rootProject.file("gradle/libs.versions.toml").readText()
        val roborazziVersion = Regex("""^roborazzi\s*=\s*"([^"]+)"""", RegexOption.MULTILINE)
            .find(tomlText)
            ?.groupValues
            ?.get(1)
            ?: error("Missing roborazzi version in gradle/libs.versions.toml")
        dependencies {
            classpath("io.github.takahirom.roborazzi:roborazzi-gradle-plugin:$roborazziVersion")
        }
    }
}

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "app.peer.mobile"
    compileSdk = 35
    defaultConfig {
        applicationId = "app.peer.mobile"
        minSdk = 28
        targetSdk = 35
        versionCode = 1
        versionName = "0.2.0-rc.1"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildFeatures { compose = true }
    testOptions {
        unitTests.isIncludeAndroidResources = true
        unitTests.all {
            it.systemProperty("jna.boot.library.path", layout.buildDirectory.dir("native-test").get().asFile.absolutePath)
        }
    }
    // Optional upload key. Debug builds keep the default debug keystore so
    // mobile-android CI can assembleDebug without these variables.
    val peerReleaseKeystorePath = System.getenv("PEER_ANDROID_KEYSTORE_PATH")
    val peerReleaseKeystorePassword = System.getenv("PEER_ANDROID_KEYSTORE_PASSWORD")
    val peerReleaseKeyAlias = System.getenv("PEER_ANDROID_KEY_ALIAS")
    val peerReleaseKeyPassword = System.getenv("PEER_ANDROID_KEY_PASSWORD")
    val peerReleaseKeystore = if (peerReleaseKeystorePath.isNullOrEmpty()) null else project.file(peerReleaseKeystorePath)
    if (!peerReleaseKeystorePath.isNullOrEmpty()
        && !peerReleaseKeystorePassword.isNullOrEmpty()
        && !peerReleaseKeyAlias.isNullOrEmpty()
        && !peerReleaseKeyPassword.isNullOrEmpty()
        && peerReleaseKeystore != null
        && peerReleaseKeystore.isFile
    ) {
        signingConfigs.create("release") {
            storeFile = peerReleaseKeystore
            storePassword = peerReleaseKeystorePassword
            keyAlias = peerReleaseKeyAlias
            keyPassword = peerReleaseKeyPassword
        }
        buildTypes.getByName("release").signingConfig = signingConfigs.getByName("release")
    }
}
kotlin { jvmToolchain(17) }
if (providers.gradleProperty("peerSkipRoborazzi").orNull != "true") {
    apply(from = "roborazzi.gradle")
}

dependencies {
    implementation(files("libs/peer-mobile-ffi.aar"))
    implementation("net.java.dev.jna:jna:${libs.jna.get().version}@aar")
    implementation(libs.coroutines)
    implementation(libs.activity)
    implementation(libs.appcompat)
    implementation(libs.biometric)
    implementation(libs.lifecycle)
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.material)
    implementation(libs.okhttp)
    implementation(libs.zxing)
    implementation(libs.firebase)

    testImplementation(libs.junit)
    testImplementation(libs.robolectric)
    testImplementation(libs.compose.test)
    testImplementation(libs.roborazzi.core)
    debugImplementation(libs.compose.test.manifest)
}
