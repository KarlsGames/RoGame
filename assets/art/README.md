# 美術素材：怎麼改圖

所有畫面都是分層的 SVG，沒有整張大圖。改一個零件只要動一個小檔案，存檔後在遊戲裡按 **F5** 就會重新載入（讀取失敗時保留舊圖，錯誤印在終端機）。

| 想改什麼 | 改哪裡 |
| --- | --- |
| 某個物件的樣子（鳥居、燈籠、天守的某層屋簷） | `sky/` `far/` `mid/` `deck/` `fore/` 裡對應的 SVG。零件都是有名字的群組，例如 `far/castle.svg` 的 `roof_1`、`wall_2` |
| 物件的位置、大小、前後順序、視差、景深模糊 | `scene.ron`（圖層寫 `blur: 4.0` 就會模糊，改成 0 就不模糊） |
| 角色的外觀 | `chars/*.svg`，零件例如 `head`、`arm_f`、`shin_b`、`tail_3` |
| 武器的外觀 | `weapons/*.svg`，握把在 (0,0)，刀尖朝右 |
| 誰拿什麼武器、角色大小 | `characters.ron` |
| 動作姿勢 | `poses.ron`，每格寫各零件的旋轉角度與位移 |
| 第二、三幕的場景 | `scene_act2.ron`（城下町焰巷）、`scene_act3.ron`（天守修羅壇，室內） |
| 主角拿指定武器時的動作組 | `player_weapons.ron`（`--weapon` 的武器 id → `poses.ron` 的動作組名稱） |
| 掉落物圖示、介面底圖 | `drops/` `hud/` |
| 神龕的卡面圖示 | `cards/`（一個 upgrade id 一張 180×180，id 見 `assets/data/upgrades.ron`） |
| 刀光、血花、雨、火星、花瓣 | `crates/jh_app/src/window/scene.rs` |
| 介面文字與排版 | `crates/jh_app/src/window/hud.rs` |

### 武器檔案一覽（weapons/）

- `odachi_heavy.svg` 大太刀・崩山：`hilt` `cord` `guard` `blade`
- `yari_cross.svg` 十文字槍・貫影：`shaft` `butt` `binding` `cross_blades` `head`
- `kusarigama_std.svg` 鎖鎌・渦蛇：`handle` `wrap` `ring` `blade` `chain` `weight`
- `tanegashima_std.svg` 種子島・鐵筒：`ramrod` `stock` `barrel` `bands` `lock` `guard`
- `super_thunder_naginata.svg` 雷鳴薙刀・轟天：`shaft` `thunder_pattern` `guard` `blade` `bolts` `cloud`
- `super_fire_fan_blade.svg` 烈焰鐵扇・炎刃：`fan` `hilt` `guard` `aura` `blade` `flames`
- `super_jade_wakizashi.svg` 翠嵐雙脇差・疾風：`hilt_a` `guard_a` `blade_a` `hilt_b` `guard_b` `blade_b` `wind` `leaves`
- `ult_golden_dragon.svg` 金墨龍神太刀：`hilt` `guard` `dragon_back` `blade` `dragon`（`body` `mane` `claws` `head`）`clouds` `dust`
- `ult_void_kanabo.svg` 紫電虛空金碎棒：`grip` `ring` `club` `spikes` `cracks` `bolts` `void_smoke`
- `ult_sunfire_halberd.svg` 天照日輪戟：`shaft` `shaft_medallion` `sun_ring` `socket` `blade` `ribbons` `talisman_1`～`talisman_4` `embers`

### 新增場景檔案一覽（sky/ far/ mid/ deck/ fore/）

- `sky/cloud_act2.svg` 焰色橫雲：`cloud`
- `sky/cloud_moon.svg` 月前橫雲：`cloud`
- `sky/gradient_act2.svg` 城下町夜空：`streaks`
- `sky/keep_wall_act3.svg` 天守內壁：`wall`
- `far/altar.svg` 鬼面祭壇：`altar` `frame` `mask` `rope` `steps` `candles`
- `mid/burning_house.svg` 焚燒町家：`house` `roof_top` `upper_floor` `roof_low` `lower_floor` `posts` `embers`
- `mid/keep_pillar.svg` 朱漆金箍柱：`pillar`
- `mid/shop_banner.svg` 暖簾與斷招牌：`banner` `noren` `crest` `broken_sign`
- `mid/war_banner.svg` 鬼面戰旗：`banner` `crest`
- `deck/alley_fence.svg` 巷弄矮木柵：`fence`
- `deck/altar_rail.svg` 朱漆矮欄：`rail`
- `deck/lacquer_floor.svg` 黑漆地板：`floor` `boards` `reflections` `front_edge`
- `deck/street.svg` 城下町石板路：`street` `stones` `firelight` `gutter`
- `deck/wet_sheen.svg` 濕橋板反光：`sheen`
- `fore/charred_beam.svg` 前景焦黑倒樑：`beam`
- `fore/pine_trunk.svg` 前景老松主幹：`trunk`
- `fore/torn_curtain.svg` 前景破幕：`curtain`

### 可破壞物件一覽（props/）

腳底中心在 (0,0)。每種各有完好與殘骸兩張，殘骸朝右，程式會自動鏡射。

- `lantern.svg`、`lantern_rubble.svg` 燈籠柱
- `barrel.svg`、`barrel_rubble.svg` 油桶
- `pillar.svg`、`pillar_rubble.svg` 木柱。`column` 群組以 `data-pivot` 為軸，由程式烘出 6 格倒下畫面，角度在 `art.rs` 的 `PILLAR_FALL_DEG`
- `rift.svg` 斷層裂隙：`halo` `ground` `tear` `stones`，打斷藏有裂隙的木柱後出現

擺放位置在 `crates/jh_sim/src/props.rs` 的 `LAYOUTS`，不在 `scene.ron`，因為它們會影響戰鬥判定。

### 神龕與武器欄一覽（hud/ cards/）

- `hud/map.svg` 開局的章節總覽掛軸（1100×440）：`scroll` `act_1`～`act_3` `route`；`hud/map_select.svg` 選中框、`hud/map_lock.svg` 未解鎖遮罩
- `hud/shard.svg` 核心碎片（64×64）
- `hud/medal_0.svg`～`medal_5.svg` 每波獎牌（120×120）：礫岩、青銅、精鋼、黃金、白金、純白金，群組 `crown` `guard` `fault`
- `hud/card.svg` 神龕卡底（360×540）：`cord` `mount` `paper` `trim` `rods`
- `hud/card_lit.svg` 游標亮框（420×600，墊在游標那張卡之下）：`halo` `frame`
- `hud/forge_panel.svg` 鐵砧面板（1120×190）：`rule` `embers` `anvil` `hammer` `sparks`
- `hud/weapon_slot.svg`、`hud/weapon_slot_on.svg` 武器欄底（330×58；使用中那格畫亮的）：`stroke` `edge` `knot`
- `cards/` 神龕卡面，一個 upgrade id 一張（180×180）：`seal_thunder` 雷印、`seal_fire` 焰印、`seal_wind` 風印、`scroll_dragon_vein` 龍脈殘卷、`scroll_demon_god` 鬼神殘卷、`scroll_sunfire` 天照殘卷、`affix_keen` 鋒利、`affix_break` 斬破、`affix_tempo` 疾風

## 規則

- 角色一律畫成面向右，面向左由程式鏡像。
- 會動的零件要寫成 `<g id="名稱" data-pivot="x y">`，`data-pivot` 是關節位置；`root` 的關節是腳底。
- 武器插在 `<g id="weapon" data-pivot="手的位置">` 裡，這個群組保持空白。
- 角色的明暗是漸層 `cel_顏色`，改一個漸層，用到它的零件會一起變色。
- 場景物件用 `Boil(n)` 時，SVG 裡 `seed="1"` 的雜訊會逐格替換，讓火和煙跳動。
- 同一個 SVG 裡 id 不可重複（漸層與圖形也算）。

## 一次檢查全部角色姿勢

待機和行走各有 8 格，分別在 56 和 28 個模擬影格內播完。行走每格交替停留 4、3 個影格。攻擊的前三格保留原有蓄勢、命中、收勢，後三格補過渡。姿勢圖按檔案順序輸出，檢查實際揮擊時請從 0 開始數，依序看 0、3、1、4、2、5。命中停頓時會停在命中格。

閃避依序看 1、0、2，分別是蹬地、滑行與收身。殘影沿用第 0 格，三段共用原本的 12 格無敵時間。

```
cargo run --release -p jh_app --bin jinjo-hyakki-window -- --art-sheets target/art-sheets
```

會替每個角色輸出一張 PNG，不開遊戲視窗。
