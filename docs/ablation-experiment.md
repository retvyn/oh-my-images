# 消融实验对照表（Ablation & SSOT Consolidation）

本文档记录 `oh-my-images` 在「功能消融正交化 + 统一工作台壳层 + RBAC 真闭环 + DESIGN-3.md 重构」中下线/收敛的每一个重叠模块、有效能力的无损承接去向、唯一事实源（SSOT）配置优先级及静态零死代码验证。

## 1. 已消融重叠模块对照表

| 消融项（原入口 / 模块） | 原文件 / 实现 | 消融处理方式 | 有效能力 100% 无损去向（SSOT） | 平滑兼容重定向 |
| --- | --- | --- | --- | --- |
| 旧「主题管理」 (`/admin/themes`) | `web/src/features/admin/ThemesAdminPage.tsx`（已删除）、`web/src/components/home-blocks.tsx` 遗留网格组件、`ui-store.ts` `applyThemeTokens` | 完全移除前端页面与 `/api/v1/configs` 中旧 `theme.payload` 覆盖逻辑；后端 `/api/v1/admin/themes/*` 仅保留受 `appearance:manage` 保护的导入安全兼容接口 | `/admin/appearance?tab=appearance`（模块化外观工作室：配色方案、Dala 暗曜星群预设、认证页布局与背景、自定义 CSS） | `/admin/themes` → `/admin/appearance?tab=appearance` |
| 旧「页面管理」 (`/admin/pages`) | `web/src/features/admin/SiteAdminPages.tsx` 中 `PagesPage`（已移除） | 下线独立页面管理列表，消除与积木自定义页面的双写入口 | `/admin/appearance?tab=blocks`（自定义积木页面新建/发布 + 工具栏「导航外链」弹窗完整承接外链 CRUD、`show_in_nav`、`show_in_footer`、`footer_group`、`sort_order`） | `/admin/pages` → `/admin/appearance?tab=blocks` |
| 旧「设置 → 界面风格」 (`/admin/settings/appearance`) | `web/src/features/admin/SettingsPage.tsx` 中 `appearance` 标签页与重复挂载的 `FooterDesignerPanel` | 从系统设置标签页移除 | `/admin/appearance?tab=appearance`（无损吸收 `default_color_mode` 默认明暗模式、`admin_style` 工作台舒适/紧凑密度、`footer_text` 底部版权文本及 `footer_config` 页脚与二维码配置） | `/admin/settings/appearance` → `/admin/appearance?tab=appearance` |
| 旧独立「站点素材库」 (`/admin/site-assets`) | `web/src/features/admin/AdminOpsExtensions.tsx` 中 `SiteAssetsPage`（已移除） | 从二级设置侧栏移除重复入口 | `/admin/appearance?tab=assets`（外观工作室内置站点素材库，支持分类筛选、上传、一键复制与删除） | `/admin/site-assets` → `/admin/appearance?tab=assets` |
| 重复后台布局壳层 (`AdminLayout`) | `web/src/features/admin/AdminLayout.tsx`（已删除） | 废除前后台分离双壳层 | `web/src/components/shell/WorkspaceLayout.tsx`（个人图库空间与管理/设置双子空间共享同一常驻左栏工作台壳层，彻底消除前后台跳变） | `/admin/*` 与个人工作台统一挂载于 `WorkspaceLayout` |
| 重复「游客上传开关」 (`general` vs `auth`) | `SettingsPage.tsx` `general` 与 `auth` 两处同时暴露 `allow_guest_upload` | 从 `general` 标签页移除重复开关 | `/admin/settings/auth`（认证与访问策略唯一事实源，同步控制公开注册、游客上传、公共广场与验证通道） | 同一表单组 `/admin/settings/auth` |
| 用户侧分散「个人资料」「API 令牌」入口 (`/profile`, `/tokens`) | 独立顶层路由 `/profile`、`/user/profile`、`/tokens`、`/user/tokens` | 收口为 `/settings/*` 统一个人设置中心标签页 | `/settings/profile`（资料与邮箱/手机/OAuth 绑定）与 `/settings/tokens`（API 令牌签发与吊销），并入统一 8 标签页个人设置中心（资料、令牌、安全、上传、通知、账单、邀请与兑换、隐私与合规） | `/profile`, `/user/profile` → `/settings/profile`；`/tokens`, `/user/tokens` → `/settings/tokens` |

## 2. 边界梳理与职责收敛对照表

| 关联模块组 | 职责边界划分（SSOT） | 界面互链与防误配提示 |
| --- | --- | --- |
| 全局控制 (`/admin/settings/control`) vs 角色组 (`/admin/groups`) | 全局控制定义全站兜底默认上限；角色组配置（单文件大小、频率限制、容量配额、可用存储与处理驱动）**优先级高于全局控制** | 两页顶部均展示职责优先级说明条，并提供一键直达互跳按钮 |
| 储存策略 (`/admin/storages`) vs 存储设置 (`/admin/settings/storage`) vs 分发运维 (`/admin/delivery-ops`) | `storages` 负责底层储存节点与连通性测试；`settings/storage` 负责全局默认储存策略与 SHA-256 去重开关；`delivery-ops` 负责图片处理预设、自定义访问域名、CDN 缓存刷新、在线储存迁移与占位图 | 三页顶部均明确标示各自职责并提供直达互链按钮，消除配置迷失 |
| 公告管理 (`/admin/notices`) vs 通知群发 (`/admin/notifications-ops`) | `notices` 负责公开站点顶部置顶横幅与首次访问弹窗；`notifications-ops` 负责定向/全员站内信与邮件消息推送 | 两页顶部互链提示边界，避免运营误用通道 |

## 3. 外观与主题配置唯一事实源优先级（SSOT Precedence）

1. **用户显式明暗偏好**（`localStorage` `omi_theme_mode` = `'light' | 'dark' | 'system'`）优先于服务端默认明暗模式；
2. **服务端外观默认明暗模式**（`configs.appearance.default_color_mode`，默认 `'dark'`，对应 Dala Void 暗曜默认态）作用于首次访问（`omi_theme_mode` 未设置时）；
3. **模块化外观工作室配色与排版**（`configs.appearance.modular_config` → `applyModularAppearance()`）为全站唯一 CSS 变量事实源；已彻底清理 `ui-store.ts` 中 `applyThemeTokens` 与 `/api/v1/configs` 中旧 `theme.payload`（固定返回 `{}`）的覆盖冲突；
4. **公开首页 / 定价页内容优先级**：若外观工作室已发布积木（`published_home_blocks` / `published_pricing_blocks` 非空），则由 `<BlockPageRenderer />` 作为唯一渲染源；未发布自定义积木时，渲染默认 `DESIGN-3.md` Dala Dark Void Constellation 旗舰舞台。

## 4. 零死代码与质量门禁证明

- **`knip` 静态依赖与导出树分析**：`pnpm --dir web exec knip`（配置 `ignoreExportsUsedInFile: false`）执行结果：**0 unused files、0 unused exports、0 unused dependencies**（`✂️ Excellent, Knip found no issues.`）。
- **已删除死代码文件与遗留组件**：
  - 删除 `web/src/features/admin/ThemesAdminPage.tsx`
  - 删除 `web/src/features/admin/AdminLayout.tsx`
  - 裁剪 `web/src/components/home-blocks.tsx`（移除旧主题预览画布与 Vercel 网格积木，仅保留 `SafeMarkdown`、`parseSafeHref` 等活跃工具）
  - 裁剪 `web/src/components/home-optical.tsx`（移除旧 WebGL 棱镜网格，仅保留零 `setState` GPU `Magnetic` 与 `PrismMark`）
  - 裁剪 `web/src/components/home-vercel-widgets.tsx`（移除未使用的 `SyncLinkShowcaseWidget`、`AlbumShareShowcaseWidget`）
  - 清理 `web/src/lib/types.ts` 中已废弃的 `ThemeItem`、`ThemePayload`、`HomeConfig`、`SiteThemeConfig`、`HomeFeatureItem`、`HomeShowcaseItem`。
