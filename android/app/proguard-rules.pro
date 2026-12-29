# Keep WebView @JavascriptInterface methods and AndroidBridge for R8 release builds
-keepattributes JavascriptInterface,AnnotationDefault
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}
-keep class io.retvyn.ohmyimages.AndroidBridge { *; }
-keep class io.retvyn.ohmyimages.ServerProfile { *; }
