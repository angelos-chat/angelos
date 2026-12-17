# R8 rules for the release build. What R8 cannot see is reached by reflection or from native code.

# JNA: its native dispatcher (libjnidispatch.so) calls back into its classes by name.
-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.** { *; }
# Desktop-only parts of JNA.
-dontwarn java.awt.**

# The UniFFI bindings (package tech.route.angelos.android.core) go through JNA, which binds each
# method of a Library interface to the native symbol of the same name, fills a Structure's
# fields by name in @Structure.FieldOrder order, and invokes a Callback's method reflectively.
-keep interface * extends com.sun.jna.Library { *; }
-keep class * extends com.sun.jna.Structure { *; }
-keep class * implements com.sun.jna.Callback { *; }
-keepattributes RuntimeVisibleAnnotations

# rustls-platform-verifier's Kotlin half is called only from Rust, through JNI (its README).
-keep, includedescriptorclasses class org.rustls.platformverifier.** { *; }

# CoreTls.initialize is a JNI function the core exports under this class and method name; the
# default rules keep native methods, this keeps the class they are looked up on as well.
-keep class tech.route.angelos.android.platform.CoreTls { native <methods>; }

# Bare Kit JNI bridge (`libbare-kit.so`) calls back into Worklet.onExit, Ipc.onPoll, and
# BareKitException$Failed reflectively (the AAR ships consumer rules too; kept here defensively).
-keep class to.holepunch.bare.kit.Native { native <methods>; }
-keep class to.holepunch.bare.kit.BareKitException$Failed { <init>(int); }
-keepclassmembers class to.holepunch.bare.kit.Worklet { private void onExit(int); }
-keepclassmembers class to.holepunch.bare.kit.Ipc { private void onPoll(int); }
