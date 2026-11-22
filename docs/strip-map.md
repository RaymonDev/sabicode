# SabiCode — VS Code 1.148.0 Strip Map & Final Benchmark Report

**Baseline:** `reference/vscode` (VS Code `1.148.0`, commit `20c481e4c47`, branch `sabicode-stripped`)

---

## 1. Final Reduction Metrics (`main` vs `sabicode-stripped`)

| Metric | Original (`main`) | Stripped (`sabicode-stripped`) | Reduction |
|---|---:|---:|---:|
| **Total Repository Files** | 21,590 files | 6,244 files | **-15,346 files (-71.1%)** |
| **Total Repository Source Size** | 348.99 MB | 81.04 MB | **-267.95 MB (-76.8%)** |
| **`src/vs/` Total Files** | 14,102 files | 3,506 files | **-10,596 files (-75.1%)** |
| **`src/vs/` Source Size** | 234.35 MB | 37.99 MB | **-196.36 MB (-83.8%)** |
| **`src/vs/` Non-Test TypeScript Files** | 8,210 files | 3,212 files | **-4,998 files (-60.9%)** |
| **`src/vs/` Non-Test TypeScript Size** | 96.48 MB | 35.85 MB | **-60.63 MB (-62.8%)** |
| **`src/vs/` Non-Test TypeScript LOC** | ~2,529,290 lines | 947,214 lines | **~-1,582,076 lines (-62.5%)** |
| **`extensions/` + `copilot_shim/`** | 5,798 files (81.25 MB) | 1,776 files (16.11 MB) | **-4,022 files (-80.2% size)** |
| **Desktop Build Entrypoints / Workers / Utility Processes** | 22 bundles/processes | 14 bundles/processes | **-8 background processes/workers (-36.4%)** |

---

## 2. Verification & Speed Benchmark Results

| Check / Benchmark | Original (`main`) | Stripped (`sabicode-stripped`) | Improvement |
|---|---:|---:|---:|
| **Broken Relative Imports (`src/vs/` non-test)** | 0 | **0 across 3,212 files** | 100% resolved |
| **TypeScript Transform Errors (Node 24 `stripTypeScriptTypes`)** | 0 | **0 across 3,212 files** | 100% valid TS |
| **Full `src/vs/` TypeScript Transpilation Time** | ~4,905 ms | **1,822 ms** | **2.69x faster (-62.8% time)** |
| **Full `src/vs/` Import Graph Scan Time** | ~5,100 ms | **~1,100 ms** | **~4.6x faster (-78.4% time)** |
| **Desktop Runtime Entrypoint Graph Resolution** | 22 entrypoints + Copilot lane | **14 entrypoints (1,510 reachable modules, 17.37 MB)** | **910 ms** |
| **Extension Store (Dual Marketplace)** | Disabled in Code-OSS (`extensionsGallery` missing) | **Dual OpenVSX + Microsoft VS Code Marketplace** | Queries both registries in parallel & deduplicates by extension ID |

---

## 3. What Was Removed & Modified

### A. Dual-Registry Extension Store (OpenVSX + Microsoft Marketplace)
- Configured both `extensionsGallery` (**OpenVSX**: `https://open-vsx.org/vscode/gallery`) and `extensionsGalleryAlt` (**Microsoft VS Code Marketplace**: `https://marketplace.visualstudio.com/_apis/public/gallery`) in `product.json`.
- Updated `src/vs/platform/extensionManagement/common/extensionGalleryManifestService.ts` (`createExtensionGalleryManifest`) and `src/vs/platform/extensionManagement/common/extensionGalleryService.ts`:
  - `query()` queries both OpenVSX and Microsoft Marketplace in parallel (`Promise.allSettled`) and merges/deduplicates results by `extension.identifier.id.toLowerCase()`.
  - `getExtensions()` falls back to Microsoft Marketplace automatically for any extension ID not found on OpenVSX.
  - Fixed a crash in `extensionGalleryService.ts` where `this.productService.defaultChatAgent.extensionId` was accessed after `defaultChatAgent` was stripped.

### B. AI, Copilot, Agents, Chat, MCP & Voice
- Removed `copilot_shim/`, `extensions/copilot/`, `extensions/prompt-basics/`
- Removed `src/vs/sessions/`, `src/vs/platform/{agentHost,agentPlugins,artifactIntegrations,customizationMarketplace,localTranscription,mcp,networkFilter,sandbox,webContentExtractor}`
- Removed `src/vs/workbench/contrib/{chat,chatWindow,sessions,sessionChanges,agentsVoice,inlineChat,inlineCompletions,mcp,remoteCodingAgents,speech}`
- Removed `src/vs/workbench/contrib/terminalContrib/{chat,chatAgentTools,voice}`
- Removed `src/vs/workbench/services/{agentHost,agentEditorComments,aiEmbeddingVector,aiRelatedInformation,aiSettingsSearch,chat,inlineCompletions,localTranscription,mcp,sessions}`
- Removed `src/vs/workbench/browser/parts/sessions/`, `src/vs/workbench/common/{agentsColors,agentsSizes,chatIssue}.ts`, `src/vs/workbench/contrib/codeEditor/browser/dictation/`
- Removed AI/Chat/MCP/GitHub/Browser/Interactive/Notebook extension host bridge implementations (`mainThread*`, `extHost*`)

### C. Telemetry, OTel, Experiments, Profiling & Surveys
- Permanently disabled telemetry across Electron main, shared process, and workbench:
  - `src/vs/platform/telemetry/common/telemetryUtils.ts`: `supportsTelemetry()` unconditionally returns `false`
  - `src/vs/workbench/services/telemetry/electron-browser/telemetryService.ts`: replaced with pure `NullTelemetryService` no-op wrapper
  - `src/vs/code/electron-main/app.ts` & `src/vs/code/electron-utility/sharedProcess/sharedProcessMain.ts`: hardwired to `NullTelemetryService` / `NullAppender`
- Removed `src/vs/platform/{otel,assignment,profiling}`, `src/vs/workbench/services/{assignment,userActivity,userAttention}`
- Removed `src/vs/workbench/contrib/{telemetry,editTelemetry,bracketPairColorizer2Telemetry,surveys,tags,performance,processExplorer}` and `terminalContrib/telemetry`

### D. Cloud, Accounts, Sync, Tunnels, GitHub, Auto-Update & Enterprise Policies
- Removed `extensions/{github,github-authentication,microsoft-authentication,tunnel-forwarding}`
- Removed `src/vs/platform/{github,remoteTunnel,tunnel,userDataSync,update,meteredConnection}`
- Removed `src/vs/workbench/services/{github,tunnel,userDataSync,update}`
- Removed `src/vs/workbench/contrib/{github,authentication,editSessions,userDataSync,remoteTunnel,policyExport,meteredConnection,emergencyAlert,issue,share,update,relauncher}`

### E. Onboarding, BrowserView, Experimental UI, Tests & Repo Tooling
- Removed all TypeScript test suites (`test/`, `src/**/test`, `build/**/test`), `.github/`, `.agents/`, `.devcontainer/`, `.config/`, `.eslint-plugin-local/`, `cli/`, `remote/`
- Removed `extensions/{simple-browser,vscode-api-tests,vscode-colorize-perf-tests,vscode-colorize-tests,vscode-test-resolver}` (kept all 77 remaining language/theme/git built-in extensions)
- Removed `src/vs/platform/{browserView,accessibilitySignal,languagePacks}`, `src/vs/workbench/services/{browserView,dataChannel,localization,languageDetection}`
- Removed `src/vs/workbench/contrib/{browserView,canvases,modernUI,onboarding,welcomeGettingStarted,welcomeOnboarding,welcomeWalkthrough,welcomeViews,welcomeBanner,screenshotTool,imageCarousel,splash,languageDetection,accessibilitySignals,localization}` and `terminalContrib/wslRecommendation`
- Removed `src/vs/editor/standalone/`, `src/vs/code/browser/`, `src/vs/workbench/workbench.web.main*.ts`

### F. Optional Heavy Features Removed
- **Notebooks & Interactive REPL:** removed `extensions/{ipynb,notebook-renderers}`, `src/vs/workbench/contrib/{notebook,interactive,replNotebook}`, `src/vs/workbench/services/notebook`
- **Remote & Server:** removed `src/vs/server`, `src/vs/server-main.ts`, `src/vs/workbench/contrib/remote`
- **Secondary Workbench Views:** removed `src/vs/workbench/contrib/{testing,mergeEditor,multiDiffEditor,timeline,localHistory,searchEditor,callHierarchy,typeHierarchy,comments,userDataProfile,limitIndicator,keybindingsExport,scrollLocking}`
