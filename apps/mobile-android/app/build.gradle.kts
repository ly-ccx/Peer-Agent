plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.roborazzi)
}

android {
    namespace = "app.peer.mobile"
    compileSdk = 35
    defaultConfig {
        applicationId = "app.peer.mobile"
        minSdk = 28
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0-rc.54"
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
}
kotlin { jvmToolchain(17) }
roborazzi { outputDir.set(file("build/roborazzi")) }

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
    testImplementation(libs.roborazzi.compose)
    debugImplementation(libs.compose.test.manifest)
}
