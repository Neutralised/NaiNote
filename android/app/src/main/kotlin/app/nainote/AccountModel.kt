package app.nainote

import android.app.Application
import android.net.ConnectivityManager
import android.net.Network
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.viewModelScope
import app.nainote.data.account.*
import app.nainote.data.local.NoteLibrary
import java.io.IOException
import kotlinx.coroutines.*
import kotlinx.coroutines.channels.Channel

/** Even reopening the same user creates a new owner, with its own writer and child jobs. */
internal class Workspace(
    app: Application, val profile: Profile?, private val accounts: AccountStore,
    private val api: AccountApi, grant: Grant? = null, warning: String? = null,
) : AutoCloseable {
    private val models = ViewModelStore()
    val library = ViewModelProvider(models, object : ViewModelProvider.Factory {
        @Suppress("UNCHECKED_CAST")
        override fun <T : ViewModel> create(modelClass: Class<T>): T = LibraryModel(app, NoteLibrary(app, profile?.id)) as T
    })[LibraryModel::class.java]
    private val tasks = MainScope()
    private val online = Channel<Unit>(Channel.CONFLATED)
    private var access: Grant? = null
    val accessToken get() = access?.takeIf { it.expiresAt > System.currentTimeMillis() }?.accessToken
    var status by mutableStateOf(warning ?: if (profile == null) "登录或注册" else "正在续期…")
        private set

    init {
        if (profile != null) tasks.launch {
            var next = grant
            while (isActive) {
                try {
                    val result = next ?: withContext(Dispatchers.IO) { accounts.secret(profile.id) }?.let { api.renew(it) }
                    ensureActive()
                    val ttl = (result?.expiresAt ?: 0) - System.currentTimeMillis()
                    if (result == null || result.userId != profile.id || ttl <= 0) {
                        status = if (result != null && result.userId != profile.id) "账号已变化，请重新登录" else "会话已失效，请重新登录"
                        return@launch
                    }
                    access = result
                    next = null
                    status = "已登录"
                    delay((ttl - minOf(30000L, ttl / 5)).coerceAtLeast(250L))
                    access = null
                } catch (e: IOException) {
                    ensureActive()
                    status = "离线 · 可继续编辑"
                    withTimeoutOrNull(30000) { online.receive() }
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    status = "无法续期，请重新登录"
                    return@launch
                }
            }
        }
    }
    fun connected() { if (access == null) online.trySend(Unit) }
    override fun close() {
        tasks.cancel()
        access = null
        models.clear()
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
    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) { viewModelScope.launch { active.connected() } }
    }
    init { network.registerDefaultNetworkCallback(callback) }

    private fun change(action: suspend () -> Workspace) {
        if (busy || active.library.busy || active.library.editor != null) return
        busy = true
        error = null
        viewModelScope.launch {
            try {
                val next = action()
                active.close()
                active = next
            } catch (e: AccountError) {
                error = e.message
            } catch (e: IOException) {
                error = "无法连接账号服务，请检查网络后重试"
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                error = "无法完成账号操作，请检查系统凭据存储后重试"
            } finally { busy = false }
        }
    }
    fun login(email: String, password: String, register: Boolean) = change {
        val result = api.login(email.trim(), password, register)
        val profile = Profile(result.grant.userId, email.trim())
        withContext(Dispatchers.IO) { accounts.select(profile, result.refresh) }
        Workspace(getApplication(), profile, accounts, api, result.grant)
    }
    fun open(profile: Profile?) = change {
        withContext(Dispatchers.IO) { accounts.select(profile) }
        Workspace(getApplication(), profile, accounts, api)
    }
    fun logout() = change {
        val profile = requireNotNull(active.profile)
        var warning: String? = null
        try {
            withContext(Dispatchers.IO) { accounts.secret(profile.id) }?.let { api.logout(profile, it) }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            warning = "已在本机退出，未能撤销服务器会话"
        }
        withContext(Dispatchers.IO) { accounts.logout(profile.id) }
        Workspace(getApplication(), null, accounts, api, warning = warning)
    }
    fun clearError() { error = null }
    override fun onCleared() {
        network.unregisterNetworkCallback(callback)
        active.close()
        api.close()
    }
}
