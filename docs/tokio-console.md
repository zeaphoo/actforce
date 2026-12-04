# 用 tokio-console 调试卡死 / 任务不调度

服务端偶发「进程还在、端口还 LISTEN，但所有请求不再被处理，Ctrl+C 也没反应」。
这类问题用日志和 `ps` 都看不出根因（线程全部 idle），需要用
[tokio-console](https://github.com/tokio-rs/console) 直接看运行时里的任务状态。

## 启用方式

`console-subscriber` 是可选 feature，默认构建不受影响：

```bash
# 1) 编译带遥测的二进制（独立 target 目录，避免污染日常构建缓存）
RUSTFLAGS="--cfg tokio_unstable" \
CARGO_TARGET_DIR=target-console \
cargo build --bin actforce --features tokio-console

# 2) 用环境变量打开（默认端口 127.0.0.1:6669）
ACTFORCE_TOKIO_CONSOLE=1 ./target-console/debug/actforce

# 3) 另开终端接上（TUI）
tokio-console http://127.0.0.1:6669
```

`tokio-console` 客户端可 `cargo install tokio-console --locked`。
注意 **版本要配对**：`console-subscriber 0.5.x` ↔ `tokio-console 0.1.14`
（两者共用 `console-api` 0.9；不匹配时 TUI 会一直显示
`RECONNECTING`）。

## 关键点

- 遥测层必须**不吃 EnvFilter**：tokio 的任务 span 是 DEBUG/TRACE 级别，
  如果把 `EnvFilter` 作为 layer 加到 registry 上，会全局禁用这些 callsite，
  结果就是 TUI 里 `Tasks (0)`。正确写法是把 filter 只挂在 fmt layer 上
  （见 `crates/actforce-core/src/app.rs::init_tracing`）。
- `ConsoleLayer::spawn()` 会自带**独立线程 + 独立 current-thread runtime**，
  所以主 runtime 卡死时 TUI 仍然连得上、能看到卡死瞬间的任务列表。
- 在 TUI 里：`t` 任务视图、`r` 资源视图、`space` 暂停、`↵` 看单个任务详情、
  `←/→` 换排序列。重点看 `State`（Running / Scheduled / Idle）、
  `Busy`、`Sched`、`Polls`，以及顶部 Warnings 里的
  `tasks have never yielded`。

## 用它抓到的一个真实 bug

`start_file_watcher`（`crates/actforce-core/src/file_processing.rs`）曾经用
`std::sync::mpsc::recv_timeout(1s)` 在 async 任务里阻塞等待，并且超时分支
`continue` 回到循环——**这个 poll 永远不会返回 Pending**，等于永久占住一个
runtime worker。TUI 里表现为一个 `file_processing.rs:932` 的任务
`Running`、`Polls=1`、`Busy` 等于进程运行时长，同时 Watcher 事件消费任务
长时间停在 `Scheduled` 而得不到调度。

修复：改用 `tokio::sync::mpsc::unbounded_channel` + `recv().await`
（notify 的回调线程发送永不阻塞），现已通过 60 轮「并发上传 + 并发列目录
+ 删除」压测不再复现。

## 复现压测

```bash
# 起一个丢弃数据的实例
ACTFORCE_DATA_ROOT=/tmp/afpush ACTFORCE_PORT=5100 ./target/debug/actforce &

# 3 并发上传 → 1s → 10 并发列目录 → 删除，循环
for round in $(seq 1 20); do
  for f in 1 2 3; do
    curl -s -X PUT --data-binary "# doc $round-$f" \
      "http://localhost:5100/api/disks/default/doc-$round-$f.md" -o /dev/null &
  done; wait
  for n in $(seq 1 10); do
    curl -s -o /dev/null \
      "http://localhost:5100/api/disks/default/?json=true&sort=name&order=asc&page=1&limit=100" &
  done; wait
  curl -s -o /dev/null -X DELETE "http://localhost:5100/api/disks/default/doc-$round-1.md" &
  wait
  curl -s --max-time 2 -o /dev/null -w "round $round health=%{http_code}\n" \
    http://localhost:5100/health
done
```
