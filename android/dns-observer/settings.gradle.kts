// The DNS observer (a separate app from the companion: SPEC.md). Not built
// by CI yet.
pluginManagement {
    repositories {
        google()
        mavenCentral()
    }
}
dependencyResolutionManagement {
    repositories {
        google()
        mavenCentral()
    }
}
rootProject.name = "axross-dns-observer"
include(":app")
