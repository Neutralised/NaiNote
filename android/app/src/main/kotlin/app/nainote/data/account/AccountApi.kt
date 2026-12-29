package app.nainote.data.account

import io.ktor.client.HttpClient
import io.ktor.client.engine.okhttp.OkHttp
import io.ktor.client.plugins.HttpTimeout
import io.ktor.client.request.post
import io.ktor.client.request.setBody
import io.ktor.client.statement.bodyAsText
import io.ktor.http.ContentType
import io.ktor.http.contentType
import java.io.IOException
import java.util.UUID
import org.json.JSONException
import org.json.JSONObject

internal class Grant(val userId: UUID, val accessToken: String, val expiresAt: Long)
internal class SignIn(val grant: Grant, val refresh: String)
internal class AccountError(message: String) : Exception(message)

internal class AccountApi(val origin: String) : AutoCloseable {
    private val http = HttpClient(OkHttp) {
        followRedirects = false
        install(HttpTimeout) { requestTimeoutMillis = 15000 }
    }
    private suspend fun <T> post(action: String, body: JSONObject, parse: JSONObject.() -> T): T? {
        val response = http.post("$origin/api/v1/auth/$action") {
            contentType(ContentType.Application.Json)
            setBody(body.toString())
        }
        return when (response.status.value) {
            200, 201 -> try {
                JSONObject(response.bodyAsText()).parse()
            } catch (e: JSONException) {
                throw AccountError("账号服务返回的会话无效")
            } catch (e: IllegalArgumentException) {
                throw AccountError("账号服务返回的会话无效")
            }
            204, 401 -> null
            409 -> throw AccountError("该邮箱已注册，请直接登录")
            400 -> throw AccountError("请检查邮箱和密码格式")
            408, 429, in 500..599 -> throw IOException("账号服务暂不可用")
            else -> throw AccountError("账号服务拒绝了请求")
        }
    }
    private fun JSONObject.grant(): Grant {
        val user = UUID.fromString(getString("userId"))
        require(user.version() == 7 && user.variant() == 2)
        return Grant(user, getString("accessToken").also { require(it.isNotBlank()) }, getLong("expiresAt"))
    }
    suspend fun login(email: String, password: String, register: Boolean): SignIn {
        return post(if (register) "register" else "login", JSONObject()
            .put("email", email).put("password", password).put("deviceName", "Android").put("credentialDelivery", "token")) {
            val grant = grant()
            if (grant.expiresAt <= System.currentTimeMillis()) throw AccountError("访问令牌已过期，请检查系统时间")
            SignIn(grant, getString("refreshToken").also { require(it.isNotBlank()) })
        } ?: throw AccountError("邮箱或密码错误")
    }
    suspend fun renew(secret: String) = post("refresh", JSONObject().put("refreshToken", secret)) { grant() }
    suspend fun logout(profile: Profile, secret: String) {
        post("logout", JSONObject().put("refreshToken", secret).put("expectedUserId", profile.id.toString())) { Unit }
    }
    fun replicas(grant: Grant, rejected: suspend (Grant, Boolean) -> Grant?): ReplicaApi =
        RemoteReplicas(http, origin, grant, rejected)
    override fun close() = http.close()
}
