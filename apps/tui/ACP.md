# 在 ACP 客户端使用 Peer

支持 ACP 的编辑器可以通过标准输入输出启动 `peer acp`，使用 Peer 的本机模型目录、工具授权和 Evidence。ACP 会话使用客户端提供的工作目录，可以独立于桌面运行。请使用发布说明列有 ACP 的 CLI 构建。

## 配置客户端

在 Zed 设置中把下面的条目合并到 `agent_servers`。其他客户端可使用相同的命令和参数，按各自的 Agent 配置格式填写。

```json
{
  "agent_servers": {
    "Peer": {
      "type": "custom",
      "command": "peer",
      "args": ["acp"]
    }
  }
}
```

如果编辑器找不到 `peer`，在终端运行 `command -v peer`，将得到的可执行文件绝对路径填入 `command`。先在 Peer 配好模型与本机凭据，再在编辑器里打开新的 Peer 会话。

## 会话与授权

- 会话由客户端提供本机已有目录的绝对路径，支持文本输入、增量输出和取消。每条会话一次处理一个请求。
- 支持会话配置的客户端可以显示模型选项。推理强度与上下文窗口取决于所选模型提供的选项。切换配置前，请结束当前生成或审批。
- Peer 的本地 Provider 执行文件与 Shell 操作。客户端可对需要批准的请求选择本次允许或本次拒绝。取消或断连会结束等待中的审批。
- 接入范围以客户端和 CLI 的实际版本为准。当前原生入口支持新建会话，客户端应以文本发送请求，并使用 Peer 已配置的服务。

## 从源码运行

```sh
cargo build --locked -p peer-cli -p peer-credential-helper
target/debug/peer-native acp
```

构建命令在仓库根目录运行。开发用的可执行文件名为 `peer-native`，发布 CLI 通过 `peer acp` 进入同一个入口。[终端与 CLI 指南](../../docs/docs.html#cli)
