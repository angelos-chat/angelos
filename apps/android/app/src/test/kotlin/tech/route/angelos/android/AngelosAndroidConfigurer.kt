package tech.route.angelos.android

import org.robolectric.config.AndroidConfigurer
import org.robolectric.internal.bytecode.InstrumentationConfiguration
import org.robolectric.internal.bytecode.Interceptors
import org.robolectric.internal.bytecode.ShadowProviders

/**
 * Keeps the UniFFI Rust core bindings (`tech.route.angelos.android.core`) on the JVM application
 * classloader across every Robolectric sandbox (e.g. LEGACY vs NATIVE graphics mode) so all
 * sandboxes share the single `UniffiHandleMap` matching the one process-wide `libhermes_core.so`.
 */
class AngelosAndroidConfigurer(
    shadowProviders: ShadowProviders,
) : AndroidConfigurer(shadowProviders) {
    override fun configure(
        builder: InstrumentationConfiguration.Builder,
        interceptors: Interceptors,
    ) {
        super.configure(builder, interceptors)
        builder.doNotAcquirePackage("tech.route.angelos.android.core.")
    }
}
