package app.nainote

import android.app.Application
import android.net.ConnectivityManager
import android.net.Network
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import app.nainote.data.account.*
import app.nainote.data.local.NoteLibrary
import java.io.IOException
import kotlinx.coroutines.*

/** Even reopening the same user creates a new owner, with its own writer and child jobs. */
internal class Workspace(
    app: Application, val profile: Profile?, private val accounts: AccountStore,
    private val api: AccountApi, grant: Grant? = null, warning: String? = null,
) {
    val library = LibraryModel(NoteLibrary(app, profile?.id))
    private val tasks = MainScope()
    private var timer: Job? = null
    private var notifications: Job? = null
    private var renewal: Job? = null
    private var offline = false
    private var access by mutableStateOf<Grant?>(null)
    private val currentGrant get() = access?.takeIf { it.expiresAt > System.currentTimeMillis() }
    val accessToken get() = currentGrant?.accessToken
    var status by mutableStateOf(warning ?: if (profile == null) "登录或注册" else "正在续期…")
        private set

    init {
        if (profile != null) {
            library.attach { currentGrant?.let { api.replicas(it, ::rejected) } }
            refresh(grant)
        }
    }

    private fun schedule(delayMillis: Long) {
        timer = tasks.launch {
            delay(delayMillis)
            refresh()
        }
    }

    // All grant transitions run on Main. Concurrent pulls and opens join the same renewal.
    private fun refresh(initial: Grant? = null): Job {
        renewal?.takeIf { it.isActive }?.let { return it }
        timer?.cancel()
        notifications?.cancel()
        access = null
        offline = false
        status = "正在续期…"
        return tasks.launch {
            try {
                val user = checkNotNull(profile).id
                val result = initial ?: accounts.onDisk { secret(user) }?.let { api.renew(it) }
                ensureActive()
                val ttl = (result?.expiresAt ?: 0) - System.currentTimeMillis()
                if (result == null || result.userId != user || ttl <= 0) {
                    status = if (result != null && result.userId != user) "账号已变化，请重新登录" else "会话已失效，请重新登录"
                } else {
                    access = result
                    status = "已登录"
                    notifications = tasks.launch {
                        var reconnecting = false
                        while (isActive && currentGrant === result) {
                            try {
                                api.listen(result, if (reconnecting) library::sync else null, library::assetReady) { id ->
                                    if (id == null) library.syncDirectory() else library.syncNote(id)
                                }
                            } catch (e: Exception) {
                                ensureActive()
                                android.util.Log.w("Workspace", "Change notifications disconnected", e)
                            }
                            reconnecting = true
                            delay(5000)
                        }
                    }
                    schedule((ttl - minOf(30000L, ttl / 5)).coerceAtLeast(250L))
                }
            } catch (e: IOException) {
                ensureActive()
                status = "离线 · 可继续编辑"
                offline = true
                schedule(30000)
            } catch (e: AccountError) {
                status = "${e.message}，请重新登录"
            }
            library.sync()
        }.also { renewal = it }
    }

    private suspend fun rejected(sent: Grant, retried: Boolean): Grant? = withContext(Dispatchers.Main.immediate) {
        if (!tasks.isActive) return@withContext null
        if (sent !== access) {
            renewal?.join()
        } else if (!retried) {
            refresh().join()
        } else {
            timer?.cancel()
            notifications?.cancel()
            access = null
            status = "会话已失效，请重新登录"
            library.sync()
        }
        currentGrant
    }

    fun connected() {
        if (offline) refresh() else library.sync()
    }
    fun close(): Job {
        tasks.cancel()
        access = null
        return library.shutdown()
    }
}

internal class AccountModel @JvmOverloads constructor(
    app: Application, private val api: AccountApi = AccountApi(BuildConfig.API_ORIGIN)
) : AndroidViewModel(app) {
    private val accounts = AccountStore(app, api.origin)
    val profiles get() = accounts.profiles
    var active by mutableStateOf(Workspace(app, accounts.selected, accounts, api))
        private set
    var busy by mutableStateOf(false)
        private set
    var error by mutableStateOf<String?>(null)
        private set
    private val network = app.getSystemService(ConnectivityManager::class.java)
    var connected by mutableStateOf(network.activeNetwork != null)
        private set
    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            viewModelScope.launch { connected = true; active.connected() }
        }
        override fun onLost(network: Network) {
            viewModelScope.launch { connected = this@AccountModel.network.activeNetwork != null }
        }
    }
    init { network.registerDefaultNetworkCallback(callback) }

    private class Selection(val profile: Profile?, val grant: Grant? = null, val warning: String? = null)

    private fun change(action: suspend () -> Selection) {
        if (busy || active.library.busy || active.library.editor != null) return
        busy = true
        error = null
        viewModelScope.launch {
            try {
                val next = action()
                active.close().join()
                active = Workspace(getApplication(), next.profile, accounts, api, next.grant, next.warning)
            } catch (e: AccountError) {
                error = e.message
            } catch (e: IOException) {
                error = "无法连接账号服务，请检查网络后重试"
            } finally { busy = false }
        }
    }
    fun login(email: String, password: String, register: Boolean) = change {
        val result = api.login(email.trim(), password, register)
        val profile = Profile(result.grant.userId, email.trim())
        accounts.onDisk { select(profile, result.refresh) }
        Selection(profile, result.grant)
    }
    fun open(profile: Profile?) = change {
        accounts.onDisk { select(profile) }
        Selection(profile)
    }
    fun logout() = change {
        val profile = requireNotNull(active.profile)
        var warning: String? = null
        try {
            accounts.onDisk { secret(profile.id) }?.let { api.logout(profile, it) }
        } catch (e: Exception) {
            if (e !is IOException && e !is AccountError) throw e
            warning = "已在本机退出，未能撤销服务器会话"
        }
        accounts.onDisk { logout(profile.id) }
        Selection(null, warning = warning)
    }
    fun clearError() { error = null }
    override fun onCleared() {
        network.unregisterNetworkCallback(callback)
        active.close()
        api.close()
    }
}
