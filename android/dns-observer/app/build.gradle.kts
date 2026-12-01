plugins {
    id("com.android.application")
}

android {
    namespace = "io.github.c0decave.axross.dnsobserver"
    compileSdk = 36
    defaultConfig {
        applicationId = "io.github.c0decave.axross.dnsobserver"
        minSdk = 29
        targetSdk = 36
        versionCode = 1
        versionName = "0.0.1"
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
