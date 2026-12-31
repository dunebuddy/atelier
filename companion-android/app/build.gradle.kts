plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "br.com.atelier.companion"
    compileSdk = 35
    defaultConfig {
        applicationId = "br.com.atelier.companion"
        minSdk = 30
        targetSdk = 35
        versionCode = 12
        versionName = "0.9.2-rc.8"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    packaging {
        // Android 15+ (páginas de 16 KiB): .so sem compressão e mapeado direto do APK.
        jniLibs { useLegacyPackaging = false }
    }
    sourceSets {
        // Binding Kotlin gerado pelo UniFFI (companion-android/scripts/build-nativo.sh).
        getByName("main").java.srcDir("build/generated/source/uniffi/main/kotlin")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    compilerOptions.jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)
}

dependencies {
    implementation(libs.androidx.activity.compose)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.icons)
    implementation(libs.androidx.camera.core)
    implementation(libs.androidx.camera.camera2)
    implementation(libs.androidx.camera.lifecycle)
    implementation(libs.androidx.camera.view)
    implementation(libs.mlkit.barcode)
    // JNA em AAR (traz libjnidispatch.so por ABI); o binding UniFFI 0.31 exige JNA >= 5.13.
    implementation(variantOf(libs.jna) { artifactType("aar") })
    testImplementation(libs.junit)
    testImplementation(libs.json)
    androidTestImplementation(platform(libs.androidx.compose.bom))
    androidTestImplementation(libs.androidx.compose.ui.test.junit4)
    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.androidx.test.runner)
    debugImplementation(libs.androidx.compose.ui.test.manifest)
}
