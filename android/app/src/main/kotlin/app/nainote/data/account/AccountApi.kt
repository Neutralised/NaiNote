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
import org.json.JSONObject

internal class Grant(val userId: UUID, val accessToken: String, val expiresAt: Long)
internal class SignIn(val grant: Grant, val refresh: String)
internal class AccountError(message: String) : Exception(message)

internal class AccountApi(val origin: String) : AutoCloseable {
    private val http = HttpClient(OkHttp) {
        followRedirects = false
        install(HttpTimeout) { requestTimeoutMillis = 15000 }
    }
    private suspend fun post(action: String, body: JSONObject): JSONObject? {
        val response = http.post("$origin/api/v1/auth/$action") {
            contentType(ContentType.Application.Json)
            setBody(body.toString())
        }
        return when (response.status.value) {
            200, 201 -> JSONObject(response.bodyAsText())
            204, 401 -> null
            409 -> throw AccountError("该邮箱已注册，请直接登录")
            400 -> throw AccountError("请检查邮箱和密码格式")
            else -> throw IOException("账号服务暂不可用")
        }
    }
    private fun JSONObject.grant(): Grant {
        val user = UUID.fromString(getString("userId"))
        require(user.version() == 7 && user.variant() == 2)
        return Grant(user, getString("accessToken").also { require(it.isNotBlank()) }, getLong("expiresAt"))
    }
    suspend fun login(email: String, password: String, register: Boolean): SignIn {
        val data = post(if (register) "register" else "login", JSONObject()
            .put("email", email).put("password", password).put("deviceName", "Android").put("credentialDelivery", "token"))
            ?: throw AccountError("邮箱或密码错误")
        return SignIn(data.grant(), data.getString("refreshToken").also { require(it.isNotBlank()) })
    }
    suspend fun renew(secret: String) = post("refresh", JSONObject().put("refreshToken", secret))?.grant()
    suspend fun logout(profile: Profile, secret: String) {
        post("logout", JSONObject().put("refreshToken", secret).put("expectedUserId", profile.id.toString()))
    }
    override fun close() = http.close()
}
