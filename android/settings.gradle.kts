pluginManagement {
    repositories {
        google {
            content {
                includeGroupByRegex("com\\.android.*")
                includeGroupByRegex("com\\.google.*")
                includeGroupByRegex("androidx.*")
            }
        }
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
        // The Kotlin support class for rustls-platform-verifier (iroh's relay TLS
        // verifier) is an AAR the rustls project publishes as a Maven repo on a
        // branch of its GitHub repository. It used to ship inside the
        // `rustls-platform-verifier-android` crate; since 0.2.0 it does not.
        // app/build.gradle.kts picks the version out of Cargo.lock.
        maven {
            url = uri("https://github.com/rustls/rustls-platform-verifier/raw/maven-archive/android-release-support/maven/")
            content { includeGroup("org.rustls") }
        }
    }
}

rootProject.name = "Nullgate"
include(":app")
