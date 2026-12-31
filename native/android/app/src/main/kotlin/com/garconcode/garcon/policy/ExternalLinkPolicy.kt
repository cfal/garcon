package com.garconcode.garcon.policy

object ExternalLinkPolicy {
    private val segments = setOf("auth", "oauth", "oauth2", "authorize", "authorization", "login",
        "signin", "sign-in", "callback", "device", "device-code")
    private val keys = setOf("client_id", "redirect_uri", "redirect_url", "response_type", "code",
        "state", "token", "access_token", "id_token", "device_code", "user_code", "code_challenge", "code_verifier")
    private val escape = Regex("%[0-9a-fA-F]{2}")

    fun allows(deployment: Deployment, source: CanonicalUrl, target: CanonicalUrl): Boolean {
        if (!target.unescapedPath || !deployment.allows(source) || target.origin == deployment.origin) return false
        if (target.hostText.split('.').any { it in segments || it == "accounts" }) return false
        if (target.path.split('/').any { it.lowercase() in segments }) return false
        if (target.fragment?.contains('=') == true) return false
        return target.query.orEmpty().split('&').none { pair ->
            val name = pair.substringBefore('=').replace('+', ' ')
            escape.replace(name) { it.value.drop(1).toInt(16).toChar().toString() }.lowercase() in keys
        }
    }
}
