import groovy.json.JsonSlurper

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

val appVersion = (JsonSlurper().parse(rootDir.resolve("../../package.json")) as Map<*, *>)["version"] as String

android {
    namespace = "com.garconcode.garcon"
    compileSdk = 37
    buildToolsVersion = "37.0.0"

    defaultConfig {
        applicationId = "com.garconcode.garcon"
        minSdk = 24
        targetSdk = 37
        versionName = appVersion
        versionCode = providers.gradleProperty("garcon.versionCode").map(String::toInt).getOrElse(1)
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        }
    }

    buildFeatures {
        compose = true
    }

    sourceSets["main"].assets.srcDir("../../shared/bridge")
    sourceSets["test"].resources.srcDir("../../shared/policy")
    testOptions.unitTests.isReturnDefaultValues = false
}

dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.webkit)
    implementation(libs.activity)
    implementation(libs.activity.compose)
    implementation(libs.core)
    implementation(libs.compose.ui)
    implementation(libs.compose.foundation)
    implementation(libs.compose.material3)
    implementation(libs.compose.icons)
    testImplementation(libs.junit)
    testImplementation(libs.json)
    androidTestImplementation(libs.runner)
    androidTestImplementation(libs.test.core)
    androidTestImplementation(libs.uiautomator)
    androidTestImplementation(libs.mockwebserver)
    androidTestImplementation(libs.okhttp.tls)
}
