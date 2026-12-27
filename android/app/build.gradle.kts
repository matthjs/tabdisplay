import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "io.github.matthjs.tabdisplay"
    compileSdk = 35

    defaultConfig {
        applicationId = "io.github.matthjs.tabdisplay"
        minSdk = 30
        targetSdk = 35
        versionCode = providers.environmentVariable("TABDISPLAY_BUILD").getOrElse("1").toInt()
        versionName = providers.environmentVariable("TABDISPLAY_VERSION").getOrElse("0.1.0")
        ndk { abiFilters += "arm64-v8a" }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
            // Installed over USB by the desktop app, not through a store.
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin { compilerOptions { jvmTarget = JvmTarget.JVM_17 } }
