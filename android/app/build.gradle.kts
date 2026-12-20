plugins {
    id("com.android.application")
}

android {
    namespace = "dev.mimesis.mimi"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.mimesis.mimi"
        minSdk = 26
        targetSdk = 35
        versionCode = 2
        versionName = "0.2"
        ndk { abiFilters += listOf("arm64-v8a") }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // libmimesis.so is built by `cargo ndk` (see .github/workflows/build.yml) into this folder.
    sourceSets["main"].jniLibs.srcDir("src/main/jniLibs")
}

dependencies {
    // androidx pulls kotlin-stdlib 1.8.22 and old jdk7/jdk8 split artifacts (1.6.21): align them all.
    implementation(platform("org.jetbrains.kotlin:kotlin-bom:1.8.22"))
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.core:core:1.13.1")
    // GameActivity supplies the real InputConnection that lets Gboard work (swipe, autocorrect, voice).
    // Do NOT enable prefab: android-activity ships its own native glue for Rust.
    implementation("androidx.games:games-activity:4.4.0")
}
