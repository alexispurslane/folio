plugins {
    id("com.android.application") version "8.7.3"
}

android {
    namespace = "dev.alexispurslane.folio"
    compileSdk = 36

    defaultConfig {
        applicationId = "dev.alexispurslane.folio"
        minSdk = 28
        targetSdk = 36
        versionCode = 700
        versionName = "0.7.0"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
