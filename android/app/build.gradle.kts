plugins { id("com.android.application") }

android {
    namespace = "io.github.xdsorite.pairova"
    compileSdk = 36
    ndkVersion = "28.2.13676358"

    defaultConfig {
        applicationId = "io.github.xdsorite.pairova"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
    }

    // The release key stays out of the repository. CI passes it in through the environment.
    val key = System.getenv("PAIROVA_KEYSTORE")
    if (key != null) {
        signingConfigs.create("release") {
            storeFile = file(key)
            storePassword = System.getenv("PAIROVA_KEYSTORE_PASSWORD")
            keyAlias = "pairova"
            keyPassword = System.getenv("PAIROVA_KEYSTORE_PASSWORD")
        }
    }
    buildTypes.getByName("release") {
        isMinifyEnabled = true
        isShrinkResources = true
        proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "rules.pro")
        signingConfig = signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    lint { abortOnError = true; disable += setOf("OldTargetApi", "GradleDependency", "SetTextI18n") }
}
