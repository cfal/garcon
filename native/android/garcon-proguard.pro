-keep class com.garconcode.garcon.GarconAndroidBridge { *; }
-keepclassmembers class com.garconcode.garcon.MainActivity {
    public void loadUrlOnUi(long, java.lang.String);
    public void reloadOnUi(long, java.lang.String);
    public void stopLoadingOnUi(long);
    public void emitChooserUpdateOnUi(long);
    public void showExternalLinkDialogOnUi(long, java.lang.String, long, long, long);
    public void requestLocalNetworkPermissionOnUi(long, java.lang.String, long, long);
}
