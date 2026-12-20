# 离线情境测试

指定真实的 1280×720 游戏原图和有效点击区域，用桌面版的视觉、规则和调度循环验证连续操作。测试后端只在内存里换图。点击太早、坐标打偏、过渡期间连点、识别成错误页面都能使测试失败。

```powershell
cargo run --release --locked --offline -p sugar-runner --example offline_game -- SCENARIO.json REPORT.json
```

所有路径以情境文件所在目录为基准。省略 `settings` 使用桌面常规默认值。省略 `ocr` 使用纯视觉。需要真实 OCR 时，在 `ocr` 内填写本地 `directory`，以及 `detector`、`recognizer`、`dictionary`、`runtime` 四个 SHA-256。报告记录实际使用的后端。

从当前结算仓库直接启动时，友纪会分解垃圾桶明确可用的存档。可以使用左槽可分解的原图和分解后无可用垃圾桶的原图验证，以下示例假设游戏已关闭分解确认弹窗。

```json
{
  "name": "从归属不明的结算仓库分解",
  "assets": "runtime-data.zip",
  "time_limit_ms": 15000,
  "start": "storage",
  "screens": {
    "storage": {
      "image": "storage.png",
      "page": 41,
      "inputs": [
        {
          "input": {"kind": "tap", "area": [405, 561, 449, 605]},
          "action": "StorageDelete",
          "next": "cleared"
        }
      ]
    },
    "cleared": {
      "image": "storage-cleared.png",
      "page": 41,
      "inputs": [
        {
          "input": {"kind": "tap", "area": [1080, 625, 1210, 715]},
          "action": "StorageContinue",
          "next": null
        }
      ]
    }
  }
}
```

- 同屏可以配置多条互不重叠的输入分支。区域以 `[左, 上, 右, 下]` 表示并含边界。滑动分支用 `{"kind":"swipe", "from":[...], "to":[...]}`，返回分支用 `{"kind":"back"}`。
- `ready_after_ms` 模拟画面已出现但按钮尚未开放。提前点击会记录为 `too_early`，即使之后补点成功，本次测试也判失败。
- `swallowed` 模拟已送达但游戏没有响应。计数按本次进入画面与输入分支计算。命中后，`delay_ms` 控制画面何时切换，`next: null` 表示完成。
- 报告保留实际触点、动作、识别页、屏幕停留时长和模拟响应。截图和可点击时刻由情境提供，真实触摸延迟和游戏动画仍需实机采样验证。
