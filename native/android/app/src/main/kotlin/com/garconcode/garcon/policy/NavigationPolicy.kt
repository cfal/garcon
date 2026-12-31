package com.garconcode.garcon.policy

enum class Action { ALLOW, DENY, CHOOSER, RELOAD, READY, PROMPT }

sealed interface NavigationTarget {
    enum class Sentinel(val text: String, val action: Action) : NavigationTarget {
        SWITCH("garcon-host://switch-server/", Action.CHOOSER),
        RELOAD("garcon-host://reload-server/", Action.RELOAD),
        READY("garcon-host://page-ready/", Action.READY)
    }

    companion object {
        fun parse(text: String): NavigationTarget? =
            Sentinel.entries.firstOrNull { it.text == text } ?: CanonicalUrl.parse(text)
    }
}

object NavigationPolicy {
    fun decide(deployment: Deployment?, target: NavigationTarget?, mainFrame: Boolean = true, method: String = "GET",
               redirect: Boolean = false, gesture: Boolean = true, committed: Boolean = true): Action {
        if (deployment == null) return Action.DENY
        if (mainFrame && method != "GET") return Action.DENY
        if (target is NavigationTarget.Sentinel) {
            return if (mainFrame && committed && !redirect) target.action else Action.DENY
        }
        if (target !is CanonicalUrl) return Action.DENY
        if (!mainFrame || deployment.allows(target)) return Action.ALLOW
        return if (committed && gesture && !redirect && ExternalLinkPolicy.allows(deployment, deployment.url, target))
            Action.PROMPT else Action.DENY
    }

    fun parseBackgroundColor(input: String): List<Int>? {
        if (!input.matches(Regex("#[a-fA-F0-9]{6}"))) return null
        return input.drop(1).chunked(2).map { it.toInt(16) }
    }
}
