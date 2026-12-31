package com.garconcode.garcon.session

import com.garconcode.garcon.policy.CanonicalUrl
import com.garconcode.garcon.policy.Deployment
import com.garconcode.garcon.policy.LocalNetwork
import com.garconcode.garcon.store.SavedSelection

data class Destination(val deployment: Deployment, val name: String?, val route: CanonicalUrl = deployment.url) {
    init { require(deployment.allows(route)) }
}

data class Snapshot(val deployment: String?, val name: String?, val route: String?,
    val chooserVisible: Boolean, val draftUrl: String, val draftName: String)

sealed interface Effect {
    data class Save(val attempt: Long, val destination: Destination) : Effect
    data class Create(val session: Long, val deployment: Deployment) : Effect
    data class AskPermission(val attempt: Long) : Effect
    data class Load(val attempt: Long, val session: Long, val route: CanonicalUrl, val reload: Boolean) : Effect
    data class Deadline(val attempt: Long, val delayMs: Long) : Effect
    data class Attach(val session: Long) : Effect
    data class Retire(val session: Long) : Effect
    data class Chooser(val visible: Boolean, val failure: String? = null) : Effect
    data object ReadPermission : Effect
}

class ConnectionState(private val api: Int, private val clock: () -> Long) {
    private enum class Phase { SAVING, PERMISSION, LOADING }
    private data class Attempt(val id: Long, val session: Long, val destination: Destination,
        val reload: Boolean, val keepChooser: Boolean, var phase: Phase,
        var due: Long = 0, var extended: Boolean = false)

    private var sequence = 0L
    private var pending: Attempt? = null
    private var failed: Destination? = null
    private var live: Destination? = null
    private var session: Long? = null
    private var committed = false
    private var visible = true

    private fun chooser(show: Boolean, error: String? = null): Effect {
        visible = show
        return Effect.Chooser(show, error)
    }

    fun submit(url: String, name: String?): List<Effect> {
        if (pending != null) return emptyList()
        val target = try {
            Destination(Deployment.parse(url), SavedSelection.serverName(name))
        } catch (e: IllegalArgumentException) {
            return listOf(chooser(true, e.message))
        }
        val reload = live?.deployment?.url == target.deployment.url
        val id = ++sequence
        val destination = if (reload) target.copy(route = requireNotNull(live).route) else target
        failed = null
        pending = Attempt(id, if (reload) requireNotNull(session) else id, destination, reload, false, Phase.SAVING)
        return listOf(Effect.Save(id, destination))
    }

    fun saved(id: Long, granted: Boolean, error: String? = null): List<Effect> {
        val attempt = pending?.takeIf { it.id == id && it.phase == Phase.SAVING } ?: return emptyList()
        if (error != null) {
            pending = null
            return listOf(chooser(true, error))
        }
        if (!attempt.reload) return create(attempt, granted, false)
        live = attempt.destination
        return listOf(chooser(false)) + load(attempt)
    }

    private fun create(attempt: Attempt, granted: Boolean, retry: Boolean): List<Effect> {
        val start = Effect.Create(attempt.session, attempt.destination.deployment)
        if (api >= 37 && !granted && (retry || LocalNetwork.shouldPrompt(attempt.destination.route))) {
            attempt.phase = Phase.PERMISSION
            return listOf(start, Effect.AskPermission(attempt.id))
        }
        return listOf(start) + load(attempt)
    }

    fun permissionResult(id: Long): List<Effect> {
        val attempt = pending?.takeIf { it.id == id && it.phase == Phase.PERMISSION } ?: return emptyList()
        return load(attempt)
    }

    private fun load(attempt: Attempt): List<Effect> {
        attempt.phase = Phase.LOADING
        attempt.due = clock() + 10_000
        return listOf(Effect.Load(attempt.id, attempt.session, attempt.destination.route, attempt.reload),
            Effect.Deadline(attempt.id, 10_000))
    }

    private fun loading(id: Long) = pending?.takeIf { it.id == id && it.phase == Phase.LOADING }

    fun deadline(id: Long, provisional: CanonicalUrl?): List<Effect> {
        val attempt = loading(id) ?: return emptyList()
        val now = clock()
        if (now < attempt.due) return emptyList()
        if (!attempt.extended && provisional != null && attempt.destination.deployment.allows(provisional)) {
            attempt.extended = true
            attempt.due = now + 20_000
            return listOf(Effect.Deadline(id, 20_000))
        }
        return failure(id, "The server did not respond in time.")
    }

    fun commit(id: Long, route: CanonicalUrl): List<Effect> {
        val attempt = loading(id) ?: return emptyList()
        if (!attempt.destination.deployment.allows(route)) return emptyList()
        val old = session
        live = attempt.destination.copy(route = route)
        session = attempt.session
        committed = true
        pending = null
        return buildList {
            if (!attempt.reload) {
                add(Effect.Attach(attempt.session))
                old?.let { add(Effect.Retire(it)) }
            }
            add(chooser(attempt.keepChooser))
        }
    }

    fun routeChanged(sessionId: Long, route: CanonicalUrl) {
        val page = live ?: return
        if (session == sessionId && committed && page.deployment.allows(route)) live = page.copy(route = route)
    }

    fun failure(id: Long, message: String, stillCommitted: Boolean = true): List<Effect> {
        val attempt = loading(id) ?: return emptyList()
        pending = null
        failed = attempt.destination
        if (attempt.reload) committed = stillCommitted
        return listOfNotNull(if (attempt.reload) null else Effect.Retire(attempt.session), chooser(true, message))
    }

    fun retry(granted: Boolean): List<Effect> {
        val target = failed ?: return emptyList()
        failed = null
        val id = ++sequence
        val attempt = Attempt(id, id, target, false, false, Phase.PERMISSION)
        pending = attempt
        return create(attempt, granted, true)
    }

    fun switchServer(sessionId: Long): List<Effect> =
        if (session == sessionId && committed && pending == null) listOf(chooser(true)) else emptyList()

    fun cancel(): List<Effect> = buildList {
        pending?.takeIf { !it.reload && it.phase != Phase.SAVING }?.let { add(Effect.Retire(it.session)) }
        pending = null
        failed = null
        if (committed) add(chooser(false))
    }

    fun snapshot(draftUrl: String, draftName: String): Snapshot {
        val page = live ?: pending?.takeUnless { it.phase == Phase.SAVING }?.destination
        return Snapshot(page?.deployment?.url?.text, page?.name, page?.route?.text, visible, draftUrl, draftName)
    }

    fun restore(snapshot: Snapshot, granted: Boolean): List<Effect> {
        if (pending != null || live != null) return emptyList()
        val target = try {
            val deployment = Deployment.parse(snapshot.deployment ?: return listOf(chooser(true)))
            val route = snapshot.route?.let(CanonicalUrl::parse)?.takeIf(deployment::allows) ?: deployment.url
            Destination(deployment, SavedSelection.serverName(snapshot.name), route)
        } catch (_: IllegalArgumentException) {
            return listOf(chooser(true))
        }
        val id = ++sequence
        val attempt = Attempt(id, id, target, false, snapshot.chooserVisible, Phase.PERMISSION)
        pending = attempt
        return listOf(chooser(true)) + create(attempt, granted, false)
    }

    fun resume() = listOf(Effect.ReadPermission)
}
