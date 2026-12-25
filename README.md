# 燼城百鬼（Jinjō Hyakki）

戰國妖怪題材的 2.5D 動作遊戲，用 Rust 寫成。你是一名浪人，從外郭木橋一路殺進天守，三幕共 13 波敵人。

![第一幕：外郭木橋](docs/images/act1.jpg)

## 下載來玩

1. 到 [Releases](https://github.com/KarlsGames/RoGame/releases/latest) 下載 `RoGame-windows-x64.zip`。
2. **整包解壓縮**，不要只拿出執行檔。`assets` 資料夾必須和執行檔放在一起。
3. 執行 `jinjo-hyakki-window.exe`。

只支援 64 位元 Windows。執行檔沒有數位簽章，Windows 可能會跳出「已保護您的電腦」，選「其他資訊」再選「仍要執行」。遊戲旁邊的黑色視窗會顯示錯誤訊息，關掉它遊戲也會跟著結束。

## 操作

支援鍵盤滑鼠和 Xbox 手把，畫面下方的提示會跟著你用的裝置切換。

| 動作 | 鍵盤滑鼠 | Xbox 手把 |
| --- | --- | --- |
| 移動、神社選卡 | WASD／方向鍵 | 左搖桿／十字鍵 |
| 輕攻、取卡 | J／滑鼠左鍵 | X |
| 重攻、奧義、鍛造 | K／滑鼠右鍵 | Y |
| 閃避 | Space／Shift | A |
| 彈反、敲咒鐘 | L | B |
| 換武器、開局選幕 | Q／E | RB |
| 互動、進裂隙、再戰 | F | LB |

## 玩法重點

- **斷層時間**：快被打中的瞬間閃避，敵人會慢到四分之一速。
- **拆場景**：燈籠會起火，油桶會連鎖爆炸，木柱倒下能砸倒整排敵人。奧義命中時，還會把附近的殘骸吸過來砸向敵人。
- **戰評獎牌**：每波結束都會評分，共六階，最佳成績會存檔。
- **裂隙試煉**：有些木柱裡藏著裂隙，打斷才會出現，限時 25 秒。
- **鍛造神龕**：波次之間選卡、升級武器，湊齊印記或殘卷就能進化。

![第二幕：城下町焰巷](docs/images/act2.jpg)

進度存在 `%LOCALAPPDATA%\JinjoHyakki\crests.ron`，刪掉這個檔案就會重新開始。

## 自己建置

需要 Windows、支援 edition 2024 的穩定版 Rust（開發時用 1.100），以及 Visual Studio Build Tools 的 C++ 工具。

```sh
cargo run --release -p jh_app --bin jinjo-hyakki-window
cargo test --workspace
```

想改圖請看[美術素材說明](assets/art/README.md)。戰鬥手感的設計理由寫在[戰鬥改進計畫](docs/combat-flow-plan.md)。

## 授權

程式、美術和音效採用 [PolyForm Noncommercial 1.0.0](LICENSE)：可以遊玩、修改和分享，**不可商用**。

下載版內含的第三方套件各有自己的授權，全文在壓縮檔的 `THIRD_PARTY_LICENSES.txt`。
