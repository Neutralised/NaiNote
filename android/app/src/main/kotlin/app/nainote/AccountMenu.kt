package app.nainote

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@Composable
internal fun AccountMenu(model: AccountModel) {
    val workspace = model.active
    val profile = workspace.profile
    var show by rememberSaveable { mutableStateOf(false) }
    val enabled = !model.busy && !workspace.library.busy
    TextButton(onClick = { model.clearError(); show = true }, enabled = enabled, modifier = Modifier.fillMaxWidth()) {
        Text(profile?.email ?: "本地工作区", Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
        Text(workspace.status, style = MaterialTheme.typography.labelMedium)
    }
    if (!show) return
    var register by rememberSaveable { mutableStateOf(false) }
    var email by rememberSaveable { mutableStateOf(if (workspace.status.contains("重新登录")) profile?.email.orEmpty() else "") }
    val secret = remember { TextFieldState() }
    val password = secret.text.toString()
    val valid = password.isNotBlank() && password.codePointCount(0, password.length) in 8..128
    AlertDialog(onDismissRequest = { if (!model.busy) show = false },
        title = { Text(if (register) "注册账号" else if (profile == null) "登录账号" else "切换账号") },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("笔记保留在各自的工作区，登录不会上传本地笔记。")
                OutlinedTextField(email, { email = it }, singleLine = true, enabled = enabled, label = { Text("邮箱") },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Email))
                OutlinedSecureTextField(secret, enabled = enabled, label = { Text("密码") })
                if (register) Text("8–128 个字符，不能全为空白", style = MaterialTheme.typography.bodySmall)
                model.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                if (model.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                TextButton({ register = !register; model.clearError() }, enabled = enabled) {
                    Text(if (register) "已有账号" else "注册账号")
                }
                val others = model.profiles.filter { it != profile }
                if (profile != null || others.isNotEmpty()) {
                    HorizontalDivider()
                    Text("打开本机工作区", style = MaterialTheme.typography.labelMedium)
                    if (profile != null) TextButton({ model.open(null) }, enabled = enabled) { Text("本地工作区") }
                    for (other in others) TextButton({ model.open(other) }, enabled = enabled) { Text(other.email) }
                    if (profile != null) TextButton(model::logout, enabled = enabled) { Text("退出登录") }
                }
            }
        }, confirmButton = {
            TextButton({ model.login(email, password, register) },
                enabled = enabled && email.isNotBlank() && if (register) valid else password.isNotEmpty()) {
                Text(if (register) "注册并登录" else "登录")
            }
        }, dismissButton = { TextButton({ show = false }, enabled = !model.busy) { Text("取消") } })
}
