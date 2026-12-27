import { reorderIds } from '../reorder.ts';
import { SvelteMap } from 'svelte/reactivity';
import {onUniverseSolveResult,onUniverseSolveError} from './client';
import {factoryImplicitSignature} from '$lib/mechanics/factory-signature';
import {solveVersions, type ScopeVersions} from './solve-versions';
import { mergeDocument } from './snapshot';
import { mechanicFlowSettings } from './flow-settings';
import { effectiveProject, scopeDocument, toggleSetting } from './project-settings';
import { universeView } from "$lib/mechanics/located";
import { universePreview, type UniversePreview } from "./client";
import { MechanicCommands, type MechanicScope } from "./mechanic-commands";
import { IconCache } from "./icon-cache";
import { CatalogNameIndex } from "./catalog-names.ts";
import {
  THEME_KEY,
  UI_FONT_KEY,
  MONO_FONT_KEY,
  type ThemeMode,
  applyThemeToDocument,
  applyFontsToDocument,
  persistFontPreference,
} from "./theme-fonts.ts";
import { MechanicFlowCache, MechanicFlowPages } from "$lib/mechanic-filter";
import { diagnosticFrom } from "$lib/diagnostic";
import type { AnalysisScope, Budget_Deserialize, SettingKey } from "./bindings";
// 基于 Svelte 5 runes 的状态存储，连接前端界面与 Tauri 运行时。
//
// `runtime` 为全局单例：UI 响应式读取其 $state 字段并调用其方法发送 AppMessage。
// 每次 dispatch 后同步刷新文档与 UI 快照，前端不自行维护后端数据副本；
// 游戏上下文（原型索引、图标）与目录查询结果亦缓存在此。

import {
  accessibility,
  catalogIndex,
  dispatch,
  applyFrontier,
  syncDocument,
  listContexts,
  loadBundledDump,
  loadDump,
  installProfile,
  loadGameContext,
  loadIcon,
  onContextError,
  onCommandError,
  onContextsChanged,
  onDocumentChanged,
  onSolveError,
  onSolveResult,
  onAutoPlanProgress,
  pickProjectFile,
  openProjectFile,
  onProjectOpenRequested,
  takeProjectOpenRequests,
  pickProjectSavePath,
  prototypeDetail,
  projectSavePath,
  milestonesOrdered,
  productivity,
  implicitSources,
  mechanicFlowBatch,
  solveUniverse,
  getBlueprintLogisticsCatalog,
  generateFactoryBlueprint,
  autoPlanUniverse,
} from "./client";
import type {
  Accessible,
  AutoPlanProgress,
  BeaconLayoutStrategy,
  BlueprintExportResult,
  BlueprintGenerateOptions,
  BlueprintLogisticsCatalog,
  AppDocument,
  AppMessage,
  CatalogIndex,
  ContextInfo,
  ContextList,
  DispatchResult,
  FactoryDocument,
  FactoryId,
  UniverseId,
  UniverseDocument,
  UniverseSolveResult,
  UniverseAction,
  Location,
  HistoryFocus,
  HistoryStatus,
  IdWithQuality,
  InfiniteTechLevel,
  LpSolver,
  MechanicId,
  Milestone,
  PlanningAction,
  ProductivityView,
  ProjectId,
  ProjectDocument,
  ProjectAction,
  PrototypeDetail,
  SolveResult,
  RuntimeDiagnostic,
  DualVar,
  TimeScale,
  ExternalInputId,
} from "./types";

function projectReadKeys(project: ProjectDocument | null, target: AnalysisScope | null) {
  const settings = project?.settings;
  const domain = JSON.stringify([project?.id, target, project?.context_id, settings?.all_accessible, settings?.milestones, settings?.quality_limit, project?.planning?.ignore_surface_conditions ?? false]);
  return {domain, productivity: JSON.stringify([domain, settings?.mining_productivity, settings?.ignore_productivity, settings?.recipe_productivity, settings?.infinite_levels])};
}

export type EditGuard = NonNullable<Parameters<typeof dispatch>[1]>;

class RuntimeStore {
  // Published documents are immutable. Only the root is reactive. Never
  // wrap all entries in proxies or mutate a previously accepted snapshot.
  document = $state.raw<AppDocument | null>(null);
  private documentRevision: number | null = null;
  // Even an untracked full reply has a revision for reads. A dispatch
  // acknowledgement can be newer than the document actually on screen.
  private publishedRevision = 0;
  private session = "";
  // Editing owners are stable across commits, never across workspaces.
  private workspace = $state(0);
  private offlineGenerations = new Map<ProjectId, number>();
  // Opt in to published guard changes without making captureEdit reactive.
  // Even an identical document can be published under a new revision.
  private publication = $state(0);
  get publicationVersion() { return this.publication; }
  private factorySignatures = $state.raw<ScopeVersions>(new Map());
  private universeSignatures = $state.raw<ScopeVersions>(new Map());
  // 前端持有 UI 选择态（后端不再存储任何选择）。选中 id 为 0 时表示未选；
  // 用独立的 *Id 字段承担 id，`selectedProject`/`selectedFactory` getter 仍
  // 返回文档对象，便于模板直接读取。
  selectedProjectId = $state<ProjectId | null>(null);
  selectedFactoryId = $state<FactoryId | null>(null);
  selectedUniverseId = $state<UniverseId | null>(null);
  readonly selectedTarget = $derived<AnalysisScope | null>(
    this.selectedUniverseId != null ? { universe: this.selectedUniverseId }
      : this.selectedFactoryId != null ? { factory: this.selectedFactoryId } : null
  );
  private editLocally = $state(false);
  // Only selection and editing mode change this identity. An async picker
  // keeps the address it opened with, even across an A → B → A round trip.
  readonly settingsOwner = $derived({
    workspace: this.workspace,
    project: this.selectedProjectId,
    selection: this.selectedTarget,
    target: this.editLocally ? this.selectedTarget : null,
  });
  readonly selectedScope = $derived(scopeDocument(this.projectDefaults, this.selectedTarget));
  readonly selectedProject = $derived(this.projectDefaults &&
    effectiveProject(this.projectDefaults, this.selectedScope?.overrides));
  readonly settingsProject = $derived(this.settingsOwner.target ? this.selectedProject : this.projectDefaults);
  private previousFactoryId: FactoryId | null = null;
  selectedMechanic = $state<MechanicId | null>(null);
  universeSolve = $state<UniverseSolveResult | null>(null);
  universeSolveError = $state<string | null>(null);
  universeSolveDiagnostic=$state<RuntimeDiagnostic|null>(null);
  private universeSolveCache = new Map<string, UniverseSolveResult>();
  private universeSolveGeneration = 0;
  /** 项目 id → 保存路径（记忆路径，未保存过无条目）。 */
  projectPaths = $state<Map<ProjectId, string>>(new Map());
  solve = $state<SolveResult | null>(null);
  solveError = $state<string | null>(null);
  solveDiagnostic = $state<RuntimeDiagnostic | null>(null);
  /** 求解结果缓存：`${project}:${factory}` → 结果，切换项目/工厂时恢复。 */
  private solveCache = new Map<string, SolveResult>();
  private contextGenerations = new Map<ProjectId, number>();
  private refreshGeneration = 0;
  private refreshTask: Promise<void> | null = null;
  private pendingSends = 0;
  private implicitGeneration = 0;
  private implicitScope = '';
  private milestonesGeneration = 0;
  private productivityGeneration = 0;
  private accessibilityGeneration = $state(0);
  private pathsGeneration = 0;
  revision = $state(0);
  busy = $state(false);
  openingProjectPath = $state<string | null>(null);
  fileOpenNotice = $state<string | null>(null);
  readonly fileOpenWarnings = new SvelteMap<string, string[]>();
  private fileOpenQueue: Promise<unknown> = Promise.resolve();
  private nativeOpenTask: Promise<void> | null = null;
  private nativeOpenPending = false;
  /** 正在求解/自动规划的 (project, factory)；null = 空闲。按工厂区分，避免
   *  切换工厂时误判"当前在算"而锁死按钮。 */
  solving = $state<{ project: ProjectId; factory: FactoryId } | null>(null);
  /** 自动规划是否正在进行。它与全局 `busy`（任何交互都会短暂置位）解耦，
   *  只在真正执行自动规划时置为 true，避免后台自动重算把「自动规划」按钮误禁用。 */
  private autoPlanningLocally = $state(false);
  private autoPlanProgressByFactory = $state<Record<string, AutoPlanProgress>>({});
  private latestAutoPlanRuns = new Map<string, { id: number; finished: boolean }>();

  get autoPlanProgress(): AutoPlanProgress | null {
    return this.autoPlanProgressByFactory[`${this.selectedUniverseId!=null?"universe:":""}${this.selectedProjectId}:${this.selectedUniverseId??this.selectedFactoryId}`] ?? null;
  }

  get autoPlanning(): boolean {
    return this.autoPlanningLocally || this.autoPlanProgress !== null;
  }
  lastError = $state<string | null>(null);
  lastDiagnostic = $state<RuntimeDiagnostic | null>(null);

  private setOperationError(error: unknown): void {
    this.lastDiagnostic = diagnosticFrom(error);
    this.lastError = this.lastDiagnostic.message;
  }
  ready = $state(false);
  /** 撤销/重做可用性（启动时 history_state 初始化，之后每次 dispatch 回执同步）。 */
  history = $state<HistoryStatus>({
    can_undo: false,
    can_redo: false,
    undo_label: null,
    redo_label: null,
  });

  /** 主题模式：system(跟随系统) / light / dark。不会写死，用户可选。 */
  theme = $state<ThemeMode>("system");
  private themeMedia: MediaQueryList | null = null;
  /** 启动时读回存储的主题并监听系统偏好变化（system 模式下实时跟随）。 */
  initTheme(): void {
    const saved = typeof localStorage !== "undefined" ? localStorage.getItem(THEME_KEY) : null;
    this.theme = saved === "light" || saved === "dark" || saved === "system" ? saved : "system";
    if (typeof window === "undefined") return;
    if (!this.themeMedia) {
      this.themeMedia = window.matchMedia("(prefers-color-scheme: light)");
      this.themeMedia.addEventListener("change", () => {
        if (this.theme === "system") applyThemeToDocument(this.theme);
      });
    }
    applyThemeToDocument(this.theme);
  }
  setTheme(mode: ThemeMode): void {
    this.theme = mode;
    if (typeof localStorage !== "undefined") localStorage.setItem(THEME_KEY, mode);
    applyThemeToDocument(this.theme);
  }

  /** 界面 / 代码字体：纯前端偏好，保存在 localStorage，不进入项目文档或后端。 */
  uiFont = $state("");
  monoFont = $state("");

  /** 启动时读回本地字体设置；空字符串表示使用 app.css 的默认字体。 */
  initFonts(): void {
    this.uiFont = typeof localStorage !== "undefined" ? localStorage.getItem(UI_FONT_KEY) ?? "" : "";
    this.monoFont = typeof localStorage !== "undefined" ? localStorage.getItem(MONO_FONT_KEY) ?? "" : "";
    applyFontsToDocument(this.uiFont, this.monoFont);
  }

  setUiFont(name: string): void {
    this.uiFont = persistFontPreference(UI_FONT_KEY, name);
    applyFontsToDocument(this.uiFont, this.monoFont);
  }

  setMonoFont(name: string): void {
    this.monoFont = persistFontPreference(MONO_FONT_KEY, name);
    applyFontsToDocument(this.uiFont, this.monoFont);
  }

  resetFonts(): void {
    this.uiFont = persistFontPreference(UI_FONT_KEY, "");
    this.monoFont = persistFontPreference(MONO_FONT_KEY, "");
    applyFontsToDocument(this.uiFont, this.monoFont);
  }

  contexts = $state<ContextInfo[]>([]);
  profileCompilers = $state<ContextList["profile_compilers"]>([]);
  activeContext = $state<ContextInfo | null>(null);
  contextBusy = $state(false);
  contextError = $state<string | null>(null);

  /** 图标缓存：`type/name` → blob URL（或 null 表示无图标）。 */
  private icons = new IconCache(loadIcon);
  /** 图标缓存失效版本：缓存清空/目录加载后自增，驱动 <Icon> 组件重新拉取，
   *  修复"总流平衡等面板偶发首字母占位"（瞬时 null 被缓存后不再刷新）。 */
  iconRevision = $state(0);
  private contextListRequest = 0;
  /** 上次同步过的"项目有效上下文"id：项目上下文切换后用它驱动目录/上下文列表
   *  刷新，使后端 store 载入后"未载入"徽标消失。 */
  private syncedContextId = "";
  /** 悬停详情缓存：`kind/name` → 详情。 */
  private detailCache = new Map<string, PrototypeDetail>();
  private detailRequests = new Map<string, Promise<PrototypeDetail | null>>();
  private detailGeneration = $state(0);
  /** 机制展开流缓存：上下文/项目/工厂/机制身份 + 配置/项目设置/环境签名。
   *  每次 dispatch 后 refresh() 会用全新对象引用刷新机制列表，导致每个
   *  MechanicCard 都重新拉取展开流。按机制**内容哈希**缓存，内容不变时不重发
   *  IPC；卡片和筛选共享已完成及进行中的请求，失败可重试。 */
  private mechanicFlowCache = new MechanicFlowCache();
  private flowPages = new MechanicFlowPages(mechanicFlowBatch);
  private flowPositions = new WeakMap<FactoryDocument['mechanics'], Map<number, number>>();
  private flowSettings = new WeakMap<ProjectDocument, Map<FactoryId, string>>();
  flowRevision = $state(0);

  /** 当前上下文的全量目录索引（前端本地筛选）。 */
  catalogIndex = $state<CatalogIndex | null>(null);

  /**
   * 当前选中项目的可达性快照（选择器过滤用）。
   * `null` = 未拉取/不可用（未绑定上下文等）；任意 dispatch 后失效，
   * 打开选择器时经 `ensureAccessibility()` 惰性重拉。
   */
  accessibility = $state<Accessible[] | null>(null);
  private defaultAccessibility?: { generation: number; owner: RuntimeStore["settingsOwner"]; nodes: Accessible[] };

  /** Subscribe to backend events; call once at app start. */
  async init(): Promise<void> {
    await onProjectOpenRequested(() => { if (this.ready) void this.consumeProjectOpenRequests(); });
    await onAutoPlanProgress((progress) => {
      const key = `${progress.universe!=null?"universe:":""}${progress.project}:${progress.universe??progress.factory}`;
      const latest = this.latestAutoPlanRuns.get(key);
      if (latest && (progress.run_id < latest.id ||
          (progress.run_id === latest.id && latest.finished))) return;
      this.latestAutoPlanRuns.set(key, { id: progress.run_id, finished: !progress.running });
      if (progress.running) this.autoPlanProgressByFactory[key] = progress;
      else delete this.autoPlanProgressByFactory[key];
    });
    onUniverseSolveResult(async result => {
      if (!this.currentUniverseRevision(result)) return;
      this.revision = Math.max(this.revision, result.revision ?? 0);
      if (!await this.refreshForSolveEvent()) return;
      this.publishUniverseSolve(result);
    });
    onUniverseSolveError(async error => {
      if (!await this.refreshForSolveEvent()) return;
      if ((error.context_generation ?? undefined) !== this.contextGenerations.get(error.project)) return;
      if (this.selectedProjectId !== error.project || this.selectedUniverseId !== error.universe) return;
      if (!this.currentUniverseRevision(error)) return;
      this.universeSolveDiagnostic = diagnosticFrom(error.message);
      this.universeSolveError = this.universeSolveDiagnostic.message;
      this.universeSolving = false;
    });
    onSolveResult(async (result) => {
      const key = `${result.project}:${result.factory}`;
      if (result.revision != null && result.revision < (this.factorySignatures.get(key)?.since ?? 0)) return;
      if (!await this.refreshForSolveEvent()) return;
      if (result.revision != null && result.revision < (this.factorySignatures.get(key)?.since ?? 0)) return;
      if (!this.currentGame(result)) return;
      this.solveCache.set(key, result);
      if (this.selectedUniverseId == null && this.selectedProjectId === result.project && this.selectedFactoryId === result.factory) {
        this.solve = result;
        this.solveError = null;
        this.solveDiagnostic = null;
      }
      if (this.solving?.project === result.project && this.solving?.factory === result.factory) this.solving = null;
    });
    onSolveError(async (message) => {
      if (typeof message === 'object' && message !== null && 'project' in message) {
        if (!await this.refreshForSolveEvent()) return;
        if ((message.context_generation ?? undefined) !== this.contextGenerations.get(message.project)) return;
        if (message.project !== this.selectedProjectId || message.factory !== this.selectedFactoryId || this.selectedUniverseId != null) return;
        if (message.revision < (this.factorySignatures.get(`${message.project}:${message.factory}`)?.since ?? 0)) return;
      }
      this.solveDiagnostic = diagnosticFrom(message);
      this.solveError = this.solveDiagnostic.message;
      this.solving = null;
    });
    onContextsChanged(() => {
      // An unrelated game can be activated while an editor is pinned.
      // Invalidate on a new effective ID or installation in the receipts below.
      this.contextBusy = false;
      this.contextError = null;
      Promise.all([this.refreshContexts(), this.refresh()]).then(() => {
        if (this.selectedUniverseId != null && !this.universeSolve && !this.universeSolving)
          void this.solveSelectedUniverse();
      }).catch(error => this.setOperationError(error));
    });
    onContextError((message) => {
      this.contextError = message;
      this.contextBusy = false;
    });
    // 外部（MCP dispatch）改动文档后，拉取最新快照，实现「外部 agent + 用户」
    // 在同一个界面上实时并存协同。
    onDocumentChanged((revision) => {
      if (typeof revision === 'number') {
        this.revision = Math.max(this.revision, revision);
        if (this.documentRevision != null && revision <= this.documentRevision) return;
      }
      this.refresh().catch(error => this.setOperationError(error));
    });
    // 命令阶段失败（自动保存写盘失败等）：没有专属事件，统一进「操作」错误条，
    // 否则失败只写 stderr，界面上完全看不出来。
    onCommandError((errors) => {
      const diagnostics = errors.map(diagnosticFrom);
      this.setOperationError(diagnostics.length === 1 ? diagnostics[0] : {code: "command-failed", message: diagnostics.map(error => error.message).join("；"),
        no_provider: diagnostics.flatMap(error => error.no_provider), no_consumer: diagnostics.flatMap(error => error.no_consumer), flows: diagnostics.flatMap(error => error.flows)});
    });
    try {
      await this.refresh();
      // 前端持有选择态：初始选中第一个项目（如有）+ 其第一个工厂。
      const firstProject = this.document?.projects[0] ?? null;
      this.selectedProjectId = firstProject?.id ?? null;
      this.selectedFactoryId = firstProject?.factories[0]?.id ?? null;
      this.selectedMechanic = null;
      await this.refreshContexts();
      // 及早拉取目录索引（含本地化显示名），保证产能/机制等面板在
      // 首个渲染就能用上译名，而不是回退到内部 id。
      await this.loadCatalogIndex();
    } catch (error) {
      this.setOperationError(error);
    }
    this.ready = true;
    this.refreshOrderedMilestones().catch(() => {});
    // 首屏也要拉取与项目/工厂相关、但只在 dispatch 后刷新的派生数据；
    // 否则重新打开应用后「环境自带」外部输入与产能视图会直到第一次编辑才出现。
    this.refreshProductivity().catch(() => {});
    this.refreshImplicitSources().catch(() => {});
    // 首屏目录/上下文刷新后同步一次：目录索引会触发后端载入 store，
    // 再刷新上下文列表以清除「未载入」徽标（初始化时序里列表先于 store 载入）。
    await this.syncEffectiveContext();
    await this.consumeProjectOpenRequests();
  }

  refresh(): Promise<void> {
    this.refreshGeneration++;
    if (!this.refreshTask) {
      this.refreshTask = (async () => {
        try {
          let generation: number;
          do {
            generation = this.refreshGeneration;
            await this.refreshSnapshot(generation);
          } while (generation !== this.refreshGeneration);
        } finally {
          this.refreshTask = null;
        }
      })();
    }
    return this.refreshTask;
  }

  // The event and the reply to its refresh can straddle a replacement
  // even when the new store, revision and scope numbers happen to match.
  private async refreshForSolveEvent(): Promise<boolean> {
    const workspace = this.workspace;
    await this.refresh();
    return this.workspace === workspace;
  }

  private async refreshSnapshot(generation: number): Promise<void> {
    const base = this.documentRevision;
    let reply = await syncDocument(base);
    if (generation !== this.refreshGeneration) return;
    // Equal revisions in different sessions have unrelated document cursors.
    // A full copy may restart at a lower revision. An old untracked reply
    // carries no session identity and must still respect the existing base.
    const replaced = () => !!this.session && !!reply.session && this.session !== reply.session;
    const merge = () => replaced() ? mergeDocument(null, null, reply) : mergeDocument(this.document, base, reply);
    let shared = merge();
    if (!shared) {
      // Unknown cursor, malformed address, or delayed data. Retry once
      // without a base and never patch a different committed document.
      reply = await syncDocument(null);
      if (generation !== this.refreshGeneration) return;
      if (reply.update.kind !== 'full') throw new Error('未收到完整的工程快照');
      shared = merge();
      if (!shared) throw new Error('工程快照版本过旧，请重新加载');
    }
    this.documentRevision = reply.update.kind === 'full' && !reply.update.tracked
      ? null : reply.revision;
    const offline = new Map(reply.offline_generations);
    if (this.publishedRevision !== reply.revision || this.session !== reply.session
        || this.offlineGenerations.size !== offline.size
        || reply.offline_generations?.some(([key, version]) => this.offlineGenerations.get(key) !== version)) {
      this.publication++;
    }
    const newSession = replaced();
    this.publishedRevision = reply.revision;
    this.session = reply.session;
    this.offlineGenerations = offline;
    // The active game can be replaced without a document edit, including
    // while a solve event is queued. Always process a 'current' receipt too.
    this.updateGameVersions(new Map(reply.context_generations), newSession);
    if (newSession || reply.revision >= this.revision) {
      this.revision = reply.revision;
      this.history = reply.history;
    }
    const beforeFactory = this.factorySignatures;
    const beforeUniverse = this.universeSignatures;
    const {factories: afterFactory, universes: afterUniverse} =
      solveVersions(shared, reply, beforeFactory, beforeUniverse, this.revision);
    this.factorySignatures = afterFactory;
    this.universeSignatures = afterUniverse;
    if (!this.document) {
      this.document = shared;
      return;
    }
    if (shared === this.document && beforeFactory === afterFactory && beforeUniverse === afterUniverse) return;
    const previousContext = this.catalogContextId;
    const beforeImplicit = factoryImplicitSignature(this.document, this.selectedProjectId, this.selectedFactoryId);
    const beforeReads = this.settingsReadKeys();
    const previousProject = this.selectedProjectId;
    const previousFactory = this.selectedFactoryId;
    this.document = shared;
    for (const key of this.solveCache.keys()) {
      if (beforeFactory.get(key) !== afterFactory.get(key)) this.solveCache.delete(key);
    }
    const factoryKey = `${previousProject}:${previousFactory}`;
    if (beforeFactory.get(factoryKey) !== afterFactory.get(factoryKey)) {
      this.solve = null;
      this.solveError = this.solveDiagnostic = null;
    }
    for (const key of this.universeSolveCache.keys()) {
      if (beforeUniverse.get(key) !== afterUniverse.get(key)) this.universeSolveCache.delete(key);
    }
    const selectedKey = `${this.selectedProjectId}:${this.selectedUniverseId}`;
    const universeChanged = beforeUniverse.get(selectedKey)!==afterUniverse.get(selectedKey);
    if (universeChanged) {
      this.universeSolveGeneration++;
      this.universeSolve = null; this.universeSolving = false;
      this.universeSolveError = null; this.universeSolveDiagnostic = null;
    }

    // 保留有效选择；删除、导入或外部编辑后自动补全缺失选择。
    this.pruneSelection();
    const afterReads = this.settingsReadKeys();
    if (beforeReads.domain !== afterReads.domain || beforeReads.editor !== afterReads.editor) {
      this.accessibilityGeneration++;
      this.accessibility = null;
    }
    if (beforeReads.editor !== afterReads.editor) {
      this.orderedMilestones = null;
      this.refreshOrderedMilestones().catch(() => {});
    }
    if (beforeReads.productivity !== afterReads.productivity) {
      this.productivityInfo = null;
      this.refreshProductivity().catch(() => {});
    }
    if (previousProject !== this.selectedProjectId || previousFactory !== this.selectedFactoryId) {
      this.restoreSolveForSelection();
      this.refreshImplicitSources().catch(() => {});
    }
    if (previousProject !== this.selectedProjectId || previousContext !== this.catalogContextId) {
      this.syncEffectiveContext().catch(() => {});
    }
    if (beforeImplicit !== factoryImplicitSignature(this.document, this.selectedProjectId, this.selectedFactoryId)
      && previousProject === this.selectedProjectId && previousFactory === this.selectedFactoryId) {
      this.refreshImplicitSources().catch(() => {});
    }
    this.refreshProjectPaths().catch(() => {});

  }

  /** Capture at open/focus time. Never synthesize from the latest dispatch
   *  receipt, which can already refer to a different document. */
  captureEdit(project: ProjectId): EditGuard {
    return {session:this.session, project, revision:this.publishedRevision,
      context_generation:this.contextGenerations.get(project) ?? this.offlineGenerations.get(project) ?? 0};
  }

  /** Stable across edits to other factories, including on a full document refresh. */
  analysisVersion({project, factory, kind}: MechanicScope) {
    return (kind === "universe" ? this.universeSignatures : this.factorySignatures)
      .get(`${project}:${factory}`);
  }

  /** Send one AppMessage to the Rust runtime and refresh the snapshot.
   *
   * 返回本次 dispatch 的结果（revision / changed / created / commands），供需要
   * 「刚刚创建了什么」的调用方使用（如 openProject 选出新导入的项目）。
   */
  async send(message: AppMessage, expected?: EditGuard): Promise<DispatchResult> {
    const reportError = message.scope !== "factory" || !("solve" in message.action.action);
    return this.commitDispatch(() => dispatch(message, expected ?? null), reportError);
  }

  async applyFrontier(runId: string, index: number, expected: Budget_Deserialize[]): Promise<DispatchResult> {
    return this.commitDispatch(() => applyFrontier(runId, index, expected), false);
  }

  private async commitDispatch(operation: () => Promise<DispatchResult>, reportError: boolean): Promise<DispatchResult> {
    this.universeOperationVersion++;
    this.pendingSends++;
    this.busy = true;
    this.lastError = null;
    this.lastDiagnostic = null;
    const workspace = this.workspace;
    const checkWorkspace = () => {
      if (workspace !== this.workspace) throw Error("工程会话已更换，已忽略上一会话的操作回执。");
    };
    let result: DispatchResult;
    try {
      result = await operation();
      checkWorkspace();
      if (result.revision >= this.revision) {
        this.history = result.history;
      }
      this.revision = Math.max(this.revision,result.revision);
      await this.refresh();
      checkWorkspace();
      if (result.universe_solve) this.publishUniverseSolve(result.universe_solve, result.revision);
    } catch (error) {
      if (workspace !== this.workspace) throw error;
      // recompute / autoPlan 已按工厂展示失败原因，避免切换工厂后全局错误条仍显示上一次求解失败。
      if (reportError) this.setOperationError(error);
      if (diagnosticFrom(error).code === "stale-edit") await this.refresh().catch(() => {});
      throw error;
    } finally {
      this.busy = --this.pendingSends > 0;
    }
    // 项目上下文切换（设置上下文/换绑等）后同步目录与上下文列表，
    // 使后端 store 载入后「未载入」徽标消失。幂等：上下文未变时不处理。
    this.syncEffectiveContext().catch(() => {});
    return result;
  }

  /** 撤销一步；成功后按后端回传的 focus 聚焦到受影响的项目/工厂。 */
  async undo(): Promise<void> {
    await this.applyHistory("undo");
  }

  /** 重做一步。 */
  async redo(): Promise<void> {
    await this.applyHistory("redo");
  }

  private async applyHistory(action: "undo" | "redo"): Promise<void> {
    if (this.busy) return;
    if (action === "undo" && !this.history.can_undo) return;
    if (action === "redo" && !this.history.can_redo) return;
    const result = await this.send({ scope: "history", action });
    // 无步可退/无步可进时后端返回 changed=false：不要动选中态。
    if (result.changed && result.revision === this.revision) await this.applyHistoryFocus(result.history.focus);
  }

  /** 撤销/重做后把选中态落到受影响对象上（删除类则落回第一个项目）。 */
  private async applyHistoryFocus(focus: HistoryFocus | undefined): Promise<void> {
    const projects = this.document?.projects ?? [];
    if (focus?.project != null && projects.some((p) => p.id === focus.project)) {
      await this.selectProject(focus.project);
      if(focus.universe!=null && this.selectedProject?.universes.some(u=>u.id===focus.universe)){await this.selectUniverse(focus.universe);return;}
      if (
        focus.factory != null &&
        this.selectedProject?.factories.some((f) => f.id === focus.factory)
      ) {
        await this.selectFactory(focus.factory);
      }
      return;
    }
    const first = projects[0] ?? null;
    await this.selectProject(first?.id ?? null);
    if (first?.factories[0]) await this.selectFactory(first.factories[0].id);
  }

  // ── 可达性（选择器过滤） ────────────────────────────────────────

  /**
   * 确保当前选中项目的可达性快照已拉取；返回可达对象集合。
   * 无选中项目 / 未绑定上下文 / 拉取失败时返回 `null`（表示"不可用，
   * 不做可达性过滤"），避免把全部条目标记为不可达而误滤。
   */
  async ensureAccessibility(target = this.selectedTarget): Promise<Accessible[] | null> {
    const generation = this.accessibilityGeneration;
    const current = target === this.selectedTarget;
    if (current && this.accessibility != null) return this.accessibility;
    // The project editor can show reachable prototypes that the active
    // factory does not have. Its hover cards share a separate snapshot.
    const owner = !current && target == null ? this.settingsOwner : null;
    const cache = this.defaultAccessibility;
    if (owner && cache?.generation === generation && cache.owner === owner) return cache.nodes;
    const project = this.selectedProjectId;
    if (project == null) return null;
    try {
      const nodes = await accessibility(project, target);
      if (generation !== this.accessibilityGeneration || project !== this.selectedProjectId
          || (owner && owner !== this.settingsOwner)) return null;
      if (current) this.accessibility = nodes;
      else if (owner && !owner.target) this.defaultAccessibility = { generation, owner, nodes };
      return nodes;
    } catch {
      return null;
    }
  }

  /** 选中项目是否"无视可达性"（全可达）。 */
  get allAccessible(): boolean {
    return this.selectedProject?.settings.all_accessible ?? false;
  }

  // ── 星球隐式可用输入（外部输入面板的虚线行） ────────────────────

  /** 当前工厂的星球隐式输入（被外部输入覆盖的已剔除）。 */
  implicitSourcesCache = $state<import("./types").DualVar[]>([]);

  async refreshImplicitSources(): Promise<void> {
    const generation = ++this.implicitGeneration;
    const scope = factoryImplicitSignature(this.document, this.selectedProjectId, this.selectedFactoryId);
    if (scope !== this.implicitScope) { this.implicitScope = scope; this.implicitSourcesCache = []; }
    const project = this.selectedProjectId;
    const factory = this.selectedFactoryId;
    if (project == null || factory == null) {
      this.implicitSourcesCache = [];
      return;
    }
    try {
      const sources = await implicitSources(project, factory);
      if (generation === this.implicitGeneration && project === this.selectedProjectId && factory === this.selectedFactoryId) this.implicitSourcesCache = sources;
    } catch {
      if (generation === this.implicitGeneration && project === this.selectedProjectId && factory === this.selectedFactoryId) this.implicitSourcesCache = [];
    }
  }

  // ── 游戏上下文 ──────────────────────────────────────────────────

  private get catalogContextId(): string {
    return this.selectedProject ? this.effectiveContextId : this.activeContext?.id ?? "";
  }

  private currentGame(result: SolveResult | UniverseSolveResult): boolean {
    return (result.report?.context_generation ?? undefined) === this.contextGenerations.get(result.project);
  }

  private updateGameVersions(next: Map<ProjectId, number>, newSession: boolean): void {
    const old = this.contextGenerations;
    this.contextGenerations = next;
    const projects = new Set([...old.keys(), ...next.keys()]);
    if (newSession) {
      this.workspace++;
      this.solving = null;
      this.selectedMechanic = null;
      this.solveCache.clear();
      this.universeSolveCache.clear();
      this.autoPlanningLocally = false;
      this.autoPlanProgressByFactory = {};
      this.latestAutoPlanRuns.clear();
      this.projectPaths = new Map();
      this.refreshContexts().catch(() => {});
      // Also retire an offline editor with no installed game on either side.
      if (this.selectedProjectId != null) projects.add(this.selectedProjectId);
    }
    for (const project of projects) {
      if (!newSession && next.get(project) === old.get(project)) continue;
      for (const [key, result] of this.solveCache) if (result.project === project) this.solveCache.delete(key);
      for (const [key, result] of this.universeSolveCache) if (result.project === project) this.universeSolveCache.delete(key);
      if (old.has(project) && this.solving?.project === project) this.solving = null;
      if (this.selectedProjectId !== project) continue;
      this.solve = null;
      this.solveError = this.solveDiagnostic = null;
      this.universeSolve = null;
      this.universeSolveError = this.universeSolveDiagnostic = null;
      // The solve itself can install a missing game. Keep that request's
      // identity until its stamped result arrives. Replacing or removing a
      // previously installed game, however, supersedes all prior requests.
      if (newSession || old.has(project)) {
        this.universeOperationVersion++;
        this.universeSolveGeneration++;
        this.universeSolving = false;
      }
      this.accessibility = null;
      this.accessibilityGeneration++;
      this.clearMechanicFlowCache();
      this.clearCatalogCache();
      this.clearIconCache();
      this.orderedMilestones = this.productivityInfo = null;
      this.implicitSourcesCache = [];
      this.milestonesGeneration++;
      this.productivityGeneration++;
      this.implicitGeneration++;
      // Use the newly published selection if the document also changed.
      if (next.has(project)) queueMicrotask(() => {
        if (project !== this.selectedProjectId) return;
        void this.refreshOrderedMilestones();
        void this.refreshProductivity();
        void this.refreshImplicitSources();
        this.loadCatalogIndex().catch(() => {});
      });
    }
  }

  /** 仅有效数据源变化时重载。固定项目不会因其他数据源被激活而丢失编辑状态。 */
  async refreshContexts(): Promise<void> {
    const request = ++this.contextListRequest;
    let list: Awaited<ReturnType<typeof listContexts>>;
    try {
      list = await listContexts();
    } catch (error) {
      if (request !== this.contextListRequest) return;
      throw error;
    }
    if (request !== this.contextListRequest) return;
    const previous = this.catalogContextId;
    this.contexts = list.contexts;
    this.profileCompilers = list.profile_compilers;
    this.activeContext = list.contexts.find((entry) => entry.id === list.active) ?? null;
    if (previous !== this.catalogContextId) {
      this.clearIconCache();
      this.clearCatalogCache();
      this.clearMechanicFlowCache();
    }
    // 激活上下文就绪后立即加载目录索引（含本地化显示名），
    // 使产能/机制等面板的译名尽早生效。
    this.loadCatalogIndex().catch(() => {});
  }

  /**
   * 项目上下文变化后同步前端状态：重载目录索引（会触发后端载入该上下文的
   * store）并刷新上下文列表，使「未载入」徽标在 store 实际载入后消失。
   * 项目上下文未变时无操作（幂等；可按当前项目切换/新建触发）。
   */
  private async syncEffectiveContext(): Promise<void> {
    const ctxId = this.catalogContextId;
    if (ctxId === this.syncedContextId) return;
    // An installation may have changed while another project was selected.
    if (this.syncedContextId && this.catalogIndex?.context_id !== ctxId) {
      this.clearIconCache();
      this.clearCatalogCache();
      this.clearMechanicFlowCache();
    }
    this.syncedContextId = ctxId;
    try {
      // 先载入 store（catalog_index 后端会 ensure_context_loaded），
      // 再刷新列表：列表里的 loaded 才会反映真实载入状态。
      if (ctxId && !await this.loadCatalogIndex() && this.syncedContextId === ctxId) this.syncedContextId = "";
      await this.refreshContexts();
    } catch {
      /* 刷新失败不阻塞界面 */
    }
  }
  async loadDemoData(): Promise<void> {
    await this.runContext(async () => {
      await loadBundledDump();
      await this.refreshContexts();
    });
  }

  async loadContextFromDump(path: string): Promise<void> {
    await this.runContext(async () => {
      await loadDump(path);
      this.clearIconCache();
      await this.refreshContexts();
    });
  }

  async addProfile(base: string, rules: string): Promise<void> {
    await this.runContext(async () => {
      await installProfile(base, rules);
      await this.refreshContexts();
    });
  }

  async loadContextFromExecutable(exe: string, modDir?: string | null): Promise<void> {
    await this.runContext(async () => {
      await loadGameContext(exe, modDir);
      this.clearIconCache();
      await this.refreshContexts();
    });
  }

  async setActiveContext(id: string | null): Promise<void> {
    await this.runContext(async () => {
      // 走消息而不是 Tauri 命令：上下文动作进入 dispatch 管线后，MCP agent 与
      // GUI 走同一条路径（app 层共用 activate_context 实现）。
      await this.send({
        scope: "application",
        action: { "set-active-context": { context: id } },
      });
      await this.refreshContexts();
    });
  }

  async renameContext(id: string, name: string): Promise<void> {
    await this.runContext(async () => {
      await this.send({
        scope: "application",
        action: { "rename-context": { id, name } },
      });
      await this.refreshContexts();
    });
  }

  async deleteContext(id: string): Promise<void> {
    await this.runContext(async () => {
      await this.send({
        scope: "application",
        action: { "delete-context": { id } },
      });
      await this.refreshContexts();
    });
  }

  /** 把项目绑定到某个上下文；null = 跟随激活上下文。 */
  async setProjectContext(project: ProjectId, context: string | null): Promise<void> {
    await this.send({
      scope: "project",
      action: { project, action: { "set-context": { context } } },
    }, this.captureEdit(project));
  }

  private async runContext(action: () => Promise<void>): Promise<void> {
    this.contextBusy = true;
    this.contextError = null;
    try {
      await action();
    } catch (error) {
      this.contextError = String(error);
      throw error;
    } finally {
      // 成功路径不能依赖后端事件兜底复位：事件可能被错过，
      // 否则 UI 会永久卡在“正在加载数据…”。
      this.contextBusy = false;
    }
  }

  // ── 文件 ────────────────────────────────────────────────────────

  /** Requests are queued natively until listeners and initial state are ready. */
  private consumeProjectOpenRequests(): Promise<void> {
    this.nativeOpenPending = true;
    if (this.nativeOpenTask) return this.nativeOpenTask;
    this.nativeOpenTask = (async () => {
      while (this.nativeOpenPending) {
        this.nativeOpenPending = false;
        const paths = await takeProjectOpenRequests();
        const errors: string[] = [];
        for (const path of paths) {
          try { await this.openProjectPath(path); } catch (error) { errors.push(String(error)); }
        }
        if (errors.length) this.setOperationError(errors.join('\n'));
      }
    })().catch(error => { this.setOperationError(error); }).finally(() => { this.nativeOpenTask = null; });
    return this.nativeOpenTask;
  }

  /** 对话框、启动参数以及系统拖放/打开事件共用同一条串行队列。 */
  openProjectPath(path: string): Promise<boolean> {
    const task = this.fileOpenQueue.then(async () => {
      this.openingProjectPath = path;
      this.fileOpenNotice = null;
      this.busy = true;
      this.lastError = null; this.lastDiagnostic = null;
      try {
        const opened = await openProjectFile(path);
        // 对话框与系统批量打开共用此入口。后续打开或刷新失败都不能抹掉尚未确认的导入警告。
        if (opened.notices?.length) {
          const previous = this.fileOpenWarnings.get(opened.path) ?? [];
          this.fileOpenWarnings.set(opened.path, [...new Set([...previous, ...opened.notices.map(d => d.message)])]);
        }
        await this.refresh();
        await this.refreshProjectPaths();
        const project = opened.projects.at(-1);
        if (project == null) throw new Error(`工程「${path}」没有可打开的项目`);
        await this.selectProject(project);
        if (opened.reused) this.fileOpenNotice = `此工程已打开，已切换到现有项目：${opened.path}`;
        else if (opened.projects.length > 1) this.fileOpenNotice = `已导入 ${opened.projects.length} 个项目；请分别另存为，避免覆盖原工程合集。`;
        return true;
      } catch (error) {
        this.setOperationError(error);
        throw error;
      } finally {
        this.openingProjectPath = null;
        this.busy = false;
      }
    });
    this.fileOpenQueue = task.catch(() => {});
    return task;
  }

  async openProject(): Promise<boolean> {
    this.busy = true;
    try {
      const path = await pickProjectFile();
      if (!path) return false;
      return await this.openProjectPath(path);
    } catch (error) {
      this.setOperationError(error);
      throw error;
    } finally {
      this.busy = false;
    }
  }

  async saveCurrentProject(): Promise<boolean> {
    this.busy = true;
    const project = this.requireProject();
    try {
      // 没有记忆路径时先走「另存为」（后端 SaveProject 命令对无路径会报错，
      // 不再像过去那样靠 Tauri 命令返回 null 来区分）。
      if (this.projectSavePath(project) == null) return await this.saveProjectAs();
      await this.send({ scope: "application", action: { "save-project": { project } } });
      await this.refreshProjectPaths();
      return true;
    } catch (error) {
      this.setOperationError(error);
      throw error;
    } finally {
      this.busy = false;
    }
  }

  async saveProjectAs(): Promise<boolean> {
    this.busy = true;
    const project = this.requireProject();
    try {
      const path = await pickProjectSavePath();
      if (!path) return false;
      await this.send({
        scope: "application",
        action: { "save-project-as": { project, path } },
      });
      await this.refreshProjectPaths();
      return true;
    } catch (error) {
      this.setOperationError(error);
      throw error;
    } finally {
      this.busy = false;
    }
  }

  // ── 图标与目录 ──────────────────────────────────────────────────

  /** 同步查询已缓存的物品图标（blob URL）；未命中返回 null。 */
  peekIcon(type: string, name: string): string | null {
    return this.icons.peek(this.effectiveContextId, type, name);
  }

  /** 取物品图标（blob URL）；无图标时返回 null。带缓存（按上下文 id 区分）。 */
  getIcon(type: string, name: string): Promise<string | null> {
    return this.icons.get(this.effectiveContextId, type, name);
  }

  private clearIconCache(): void {
    this.icons.clear();
    this.iconRevision++;
  }

  /** 目录索引：一次拉取当前上下文的全量目录（前端本地筛选/分组）。 */
  private catalogLoads = new Map<string, Promise<CatalogIndex | null>>();
  private catalogGeneration = 0;

  async loadCatalogIndex(): Promise<CatalogIndex | null> {
    const contextId = this.catalogContextId;
    if (this.catalogIndex?.context_id === contextId && contextId) {
      return this.catalogIndex;
    }
    // 合并并发加载（init 的 await 与上下文切换的 fire-and-forget 可能同时触发）。
    const pending = this.catalogLoads.get(contextId);
    if (pending) return pending;
    const generation = this.catalogGeneration;
    const isCurrent = () => generation === this.catalogGeneration
      && this.catalogContextId === contextId;
    const request = (async () => {
      try {
        const index = await catalogIndex(contextId);
        // 目录（含该上下文图标）就绪后，让已渲染的 <Icon> 重新拉取，
        // 修复"首屏/上下文未就绪时图标被瞬时 null 缓存"导致的占位。
        if (isCurrent()) {
          this.catalogIndex = index;
          this.iconRevision++;
        }
        return index;
      } catch (error) {
        if (isCurrent()) this.setOperationError(error);
        return null;
      }
    })().finally(() => {
      if (this.catalogLoads.get(contextId) === request) this.catalogLoads.delete(contextId);
    });
    this.catalogLoads.set(contextId, request);
    return request;
  }

  /** 悬停详情：按 (context, kind, name) 缓存（上下文项目级绑定）。 */
  async getDetail(kind: string, name: string): Promise<PrototypeDetail | null> {
    const context = this.effectiveContextId;
    const key = `${context}/${kind}/${name}`;
    const cached = this.detailCache.get(key);
    if (cached) return cached;
    const pending = this.detailRequests.get(key);
    if (pending) return pending;
    const generation = this.detailGeneration;
    const request = prototypeDetail(kind, name, context).then((detail) => {
      if (detail && generation === this.detailGeneration) this.detailCache.set(key, detail);
      return detail;
    }).catch(() => null).finally(() => {
      if (this.detailRequests.get(key) === request) this.detailRequests.delete(key);
    });
    this.detailRequests.set(key, request);
    return request;
  }

  /**
   * 单个机制的展开流，带内容哈希缓存。`mechanic` 为机制配置对象（按当前
   * 内容判断是否需要重拉）。上下文/项目/工厂/机制 id 与配置、项目设置、环境都参与
   * 缓存键：配置不变（仅引用刷新）时直接复用，避免每次 dispatch 后所有
   * MechanicCard 重发 `mechanicFlow` IPC。
   */
  async getMechanicFlow(
    project: number,
    factory: number,
    mechanicId: number,
    mechanic: unknown,
  ): Promise<{ flow: import("./types").DualVar; amount: number }[]> {
    try {
      return await this.loadMechanicFlow(project, factory, mechanicId, mechanic);
    } catch {
      return [];
    }
  }

  // Keep a single settings signature per factory in a published project.
  // Large milestone lists should not be serialized and retained once per row.
  private flowEnvironment(project?: ProjectDocument, factory?: FactoryDocument) {
    if (!project || !factory) return '';
    let settings = this.flowSettings.get(project);
    if (!settings) {
      settings = new Map();
      this.flowSettings.set(project, settings);
    }
    let value = settings.get(factory.id);
    if (value === undefined) {
      const actual = effectiveProject(project, factory.overrides);
      value = JSON.stringify([mechanicFlowSettings(actual.settings),
        actual.planning?.ignore_surface_conditions ?? false, factory.settings]);
      settings.set(factory.id, value);
    }
    return value;
  }

  /** Same cache as mechanism cards, but preserve failures for filter progress/retry. */
  loadMechanicFlow(project: number, factory: number, mechanicId: number, mechanic: unknown) {
    const document = this.document?.projects.find(entry => entry.id === project);
    const source = document?.factories.find(entry => entry.id === factory);
    const revision = this.publishedRevision;
    const pages = this.flowPages;
    const key = JSON.stringify([document?.context_id ?? this.effectiveContextId, project, factory, mechanicId]);
    const hash = JSON.stringify(mechanic);
    return this.mechanicFlowCache.get(key, hash, () => {
      if (!source) throw Error('工厂不存在');
      // Card, index and summary callers need no knowledge of ordering.
      // Snapshots are immutable; a reorder always produces a new array.
      let positions = this.flowPositions.get(source.mechanics);
      if (!positions) {
        positions = new Map();
        for (const [i, row] of source.mechanics.entries()) positions.set(row.id, i);
        this.flowPositions.set(source.mechanics, positions);
      }
      const index = positions.get(mechanicId);
      if (index == null) throw Error('机制不存在');
      const current = source.mechanics[index].mechanic;
      if (current !== mechanic && JSON.stringify(current) !== hash) throw Error('机制配置已改变');
      return pages.get(project, factory, revision, index, mechanicId);
    }, revision, this.flowEnvironment(document, source));
  }

  /** 换上下文/项目后清空机制流缓存（同一 id 在不同上下文含义可能不同）。
   *  具体缓存按 (项目, 工厂, id) 隔离，故仅在幂等上有益。 */
  clearMechanicFlowCache(): void {
    this.flowRevision++;
    this.universePreviewCache.clear();
    this.flowPages = new MechanicFlowPages(mechanicFlowBatch);
    this.mechanicFlowCache.clear();
  }

  /** 本地化显示名（无翻译/未加载索引时回退内部 id）。O(1) Map 查找与纯文本记忆化，
   *  避免大目录下每次重渲染对 entries 做线性查找或重复解析富文本。 */
  private catalogNames = new CatalogNameIndex();

  /** Raw Factorio markup, for RichText only. IPC/prototype IDs remain unchanged. */
  richName(kind: string, name: string): string {
    return this.catalogNames.richName(kind, name, this.catalogIndex);
  }

  /** Plain visible label, safe for titles, aria labels and ordinary controls. */
  localizedName(kind: string, name: string): string {
    return this.catalogNames.localizedName(kind, name, this.catalogIndex);
  }

  /** 换上下文后清空索引/详情缓存。 */
  clearCatalogCache(): void {
    this.catalogGeneration++;
    this.catalogLoads.clear();
    this.catalogIndex = null;
    this.catalogNames.clear();
    this.detailCache.clear();
    this.detailGeneration++;
    this.detailRequests.clear();
  }

  // ── 项目 / 工厂 ─────────────────────────────────────────────────

  async newProject(name: string): Promise<void> {
    const result = await this.send({ scope: "application", action: { "new-project": { name } } });
    const project = result.created.projects[0];
    if (project != null) await this.selectProject(project);
  }

  /** 关闭项目：decision = "discard"（不保存关闭）| "save"（先保存再关闭）。 */
  async closeProject(decision: "discard" | "save" = "discard", expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    await this.send({
      scope: "application",
      action: { "close-project": { project, decision } },
    }, expected);
  }

  /** 项目保存位置（记忆路径；null = 尚未保存过）。 */
  projectSavePath(project: ProjectId): string | null {
    return this.projectPaths.get(project) ?? null;
  }

  /** 刷新全部项目的保存路径缓存（保存/导入后调用）。 */
  async refreshProjectPaths(): Promise<void> {
    const generation = ++this.pathsGeneration;
    const projects = this.document?.projects ?? [];
    const entries = await Promise.all(
      projects.map(async (project) => [project.id, await projectSavePath(project.id)] as const),
    );
    if (generation !== this.pathsGeneration) return;
    this.projectPaths = new Map(
      entries.filter((entry): entry is readonly [ProjectId, string] => entry[1] != null),
    );
  }

  async addFactory(name: string, expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    const result = await this.send({
      scope: "project",
      action: { project, action: { "add-factory": { name, template: "empty" } } },
    }, expected);
    const created = result.created.factories[0];
    if (project === this.selectedProjectId && this.selectedProject?.factories.some(f => f.id === created)) {
      await this.selectFactory(created);
    }
  }

  async addUniverse(name: string, expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    const result = await this.send({
      scope: "project",
      action: { project, action: { "add-universe": { name } } },
    }, expected);
    const created = result.created.universes[0];
    if (project !== this.selectedProjectId || !this.selectedProject?.universes.some(u => u.id === created)) return;
    this.previousFactoryId = this.selectedFactoryId;
    this.selectedUniverseId = created;
    this.selectedFactoryId = this.selectedMechanic = null;
    this.universeSolve = null;
    this.selectionChanged();
  }

  async removeUniverse(universe: UniverseId, expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    await this.send({
      scope: "project",
      action: { project, action: { "remove-universe": { universe } } },
    }, expected);
    if (project === this.selectedProjectId && this.selectedUniverseId === universe) await this.selectUniverse(null);
  }

  async selectUniverse(universe: UniverseId | null): Promise<void> {
    const previous = this.selectedUniverseId;
    this.universeSolving = false;
    if (universe != null && this.selectedUniverseId == null) {
      this.previousFactoryId = this.selectedFactoryId;
    }
    this.selectedUniverseId = universe;
    this.selectedMechanic = null;
    this.universeSolveError = null;
    this.universeSolveDiagnostic = null;
    if (universe != null) {
      this.selectedFactoryId = null;
      if (previous !== universe) this.selectionChanged();
      const key = `${this.selectedProjectId}:${universe}`;
      this.universeSolve = this.universeSolveCache.get(key) ?? null;
      if (!this.universeSolve) void this.solveSelectedUniverse();
    } else {
      this.selectedFactoryId = this.previousFactoryId;
      this.previousFactoryId = null;
      this.universeSolve = null;
      this.selectionChanged();
      void this.refreshImplicitSources();
      await this.restoreSolveForSelection();
    }
  }

  private requireUniverse(): { project: ProjectId; universe: UniverseId } {
    const project = this.requireProject();
    const universe = this.selectedUniverseId;
    if (universe == null) throw new Error("没有选中的宇宙工厂");
    return { project, universe };
  }

  private currentUniverseRevision(result: Pick<UniverseSolveResult, "project" | "universe" | "revision">, fallback?: number): boolean {
    const revision = result.revision ?? fallback;
    return revision == null || revision >= (this.universeSignatures.get(`${result.project}:${result.universe}`)?.since ?? 0);
  }

  private publishUniverseSolve(result: UniverseSolveResult, fallback?: number): void {
    if (!this.currentUniverseRevision(result, fallback) || !this.currentGame(result)) return;
    const {project, universe} = result;
    this.universeSolveCache.set(`${project}:${universe}`, result);
    if (this.selectedProjectId === project && this.selectedUniverseId === universe) {
      this.universeSolve = result;
      this.universeSolveError = this.universeSolveDiagnostic = null;
      this.universeSolving = false;
    }
  }

  async autoPlanSelectedUniverse(): Promise<void> {
    const { project, universe } = this.requireUniverse();
    const generation = ++this.universeSolveGeneration;
    this.universeSolving = false; // The previous request can no longer clear its own spinner.
    const operation = ++this.universeOperationVersion;
    this.universeSolveError = null;
    this.busy = true;
    let planned: UniverseSolveResult | null = null;
    try {
      const result = await autoPlanUniverse(project, universe);
      if (generation !== this.universeSolveGeneration) return;
      if (this.selectedProjectId !== project || this.selectedUniverseId !== universe) return;
      planned = result;
    } catch (error) {
      if (generation !== this.universeSolveGeneration || this.selectedProjectId!==project || this.selectedUniverseId!==universe) return;
      this.universeSolveDiagnostic=diagnosticFrom(error);this.universeSolveError=this.universeSolveDiagnostic.message;
    } finally {
      this.busy = false;
      const current = operation === this.universeOperationVersion;
      await this.refresh();
      if (current && operation === this.universeOperationVersion && planned && this.selectedProjectId === project && this.selectedUniverseId === universe) {
        this.publishUniverseSolve(planned);
      }
    }
  }

  async solveSelectedUniverse(): Promise<void> {
    this.universeOperationVersion++;
    const { project, universe } = this.requireUniverse();
    const generation = ++this.universeSolveGeneration;
    const current = () => generation === this.universeSolveGeneration &&
      this.selectedProjectId === project && this.selectedUniverseId === universe;
    this.universeSolveError = null;
    this.universeSolving = true;
    try {
      const reply = await solveUniverse(project, universe).then(
        value => ({value}), (error: unknown) => ({error}),
      );
      if (!current()) return;
      // A concurrent edit may have committed while its IPC receipt is still
      // pending. Check published inputs before showing either success or
      // failure. A first solve can also install the project’s game data.
      if (this.pendingSends || this.revision > this.publishedRevision ||
          ('value' in reply && !this.currentGame(reply.value))) {
        await this.refresh();
        if (!current()) return;
      }
      if ('error' in reply) throw reply.error;
      this.publishUniverseSolve(reply.value);
    } catch (error) {
      if (!current()) return;
      this.universeSolve = null;
      this.universeSolveDiagnostic = diagnosticFrom(error);
      this.universeSolveError = this.universeSolveDiagnostic.message;
    } finally {
      if (generation === this.universeSolveGeneration) this.universeSolving = false;
    }
  }

  async removeFactory({ project, factory, kind }: MechanicScope, expected?: EditGuard): Promise<void> {
    if (project !== this.selectedProjectId) return;
    if (kind === "universe") return this.removeUniverse(factory, expected);
    await this.send({
      scope: "project",
      action: { project, action: { "remove-factory": { factory } } },
    }, expected);
    if (project === this.selectedProjectId && this.previousFactoryId === factory) {
      this.previousFactoryId = this.selectedProject?.factories[0]?.id ?? null;
    }
  }

  /** 重命名项目。 */
  async setProjectName(name: string, expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    await this.send({ scope: "project", action: { project, action: { "set-name": { name } } } }, expected);
  }

  /** 重命名工厂。 */
  async setFactoryName(name: string, { project, factory, kind }: MechanicScope, expected?: EditGuard): Promise<void> {
    if (kind === "universe") {
      await this.send({
        scope: "project",
        action: { project, action: { "rename-universe": { universe: factory, name } } },
      }, expected);
      return;
    }
    await this.send({
      scope: "factory",
      action: { project, factory, action: { "set-name": { name } } },
    }, expected);
  }

  async selectProject(project: ProjectId | null): Promise<void> {
    // 前端持有选择态：只更新本地 `$state`，不再向后端同步（后端无 UI 状态）。
    const projects = this.document?.projects ?? [];
    const next = projects.find((entry) => entry.id === project) ?? projects[0];
    const changed = this.selectedProjectId !== (next?.id ?? null);
    if (!changed) return;
    this.selectedProjectId = next?.id ?? null;
    if (changed) this.selectedFactoryId = null;
    this.pruneSelection();
    this.selectedMechanic = null;
    this.selectionChanged(true);
    this.restoreSolveForSelection();
    if (changed) {
      // 选择态由前端驱动：换选项目后重拉其里程碑/产能/隐式输入。
      this.refreshImplicitSources().catch(() => {});
      // 切换项目可能绑定不同上下文：同步目录/上下文列表（清「未载入」）。
      this.syncEffectiveContext().catch(() => {});
    }
  }

  async selectFactory(factory: FactoryId | null): Promise<void> {
    const factories = this.selectedProject?.factories ?? [];
    const next = factories.find((entry) => entry.id === factory) ?? factories[0];
    const changed = this.selectedFactoryId !== (next?.id ?? null);
    if (!changed && this.selectedUniverseId == null) return;
    this.selectedFactoryId = next?.id ?? null;
    this.selectedUniverseId = null;
    this.selectedMechanic = null;
    this.selectionChanged();
    this.restoreSolveForSelection();
    if (changed) this.refreshImplicitSources().catch(() => {});
  }

  /** 当前选中 (project, factory) 键；无选中返回 (null, null)。 */
  private currentFactoryKey(): [ProjectId | null, FactoryId | null] {
    const project = this.selectedProjectId;
    const factory = this.selectedFactoryId;
    return [project, factory];
  }

  /** 当前选中 (project, factory) 是否正在求解/自动规划（按工厂区分忙状态）。 */
  get isSolvingCurrent(): boolean {
    const s = this.solving;
    return !!s && s.project === this.selectedProjectId && s.factory === this.selectedFactoryId;
  }

  /** 切换后恢复该工厂的缓存求解结果；无缓存则自动重新求解。 */
  private async restoreSolveForSelection(): Promise<void> {
    const [project, factory] = this.currentFactoryKey();
    if (project == null || factory == null) {
      this.solve = null;
      return;
    }
    const cached = this.solveCache.get(`${project}:${factory}`);
    if (cached) {
      this.solve = cached;
      this.solveError = null;
      this.solveDiagnostic = null;
    } else {
      this.solve = null;
      this.solveError = null;
      this.solveDiagnostic = null;
      if (this.solving?.project === project && this.solving?.factory === factory) return;
      this.recompute().catch(() => {});
    }
  }

  // ── 项目设置 ────────────────────────────────────────────────────

  private settingsReadKeys() {
    const active = projectReadKeys(this.selectedProject, this.selectedTarget);
    const edit = this.settingsOwner.target ? active : projectReadKeys(this.projectDefaults, null);
    return { domain: active.domain, editor: edit.domain, productivity: edit.productivity };
  }

  private selectionChanged(projectChanged = false) {
    this.accessibility = null;
    this.accessibilityGeneration++;
    if (projectChanged || this.editLocally) this.reloadEditorReads();
  }

  private reloadEditorReads() {
    this.orderedMilestones = this.productivityInfo = null;
    void this.refreshOrderedMilestones();
    void this.refreshProductivity();
  }

  editSettingsLocally(local: boolean) {
    if (local === this.editLocally || (local && !this.selectedTarget)) return;
    this.editLocally = local;
    this.reloadEditorReads();
  }

  /** Shortcuts on the production line follow the displayed field's source.
   * A setting control in the project editor always edits the project. */
  shortcutTarget(field: SettingKey) {
    return this.selectedScope?.overrides?.some(o => o.field === field)
      ? this.selectedTarget : this.settingsOwner.target;
  }

  setSetting(action: ProjectAction, expected = this.captureEdit(this.requireProject()),
             target = this.settingsOwner.target): Promise<DispatchResult> {
    const project = expected.project;
    return this.send(target
      ? { scope: "settings", action: { project, target, action: { set: action } } }
      : { scope: "project", action: { project, action } }, expected);
  }

  async changeInheritance(fields: SettingKey[], inherit: boolean, expected: EditGuard, owner: typeof this.settingsOwner) {
    const { target, project } = this.settingsOwner;
    if (!target || owner !== this.settingsOwner || project !== expected.project) throw Error("工厂已切换，请重新选择设置。");
    const action = inherit ? { inherit: { fields } } : { localize: { fields } };
    return this.send({ scope: "settings", action: { project, target, action } }, expected);
  }

  private async sendSetting(action: ProjectAction, expected?: EditGuard): Promise<void> {
    await this.setSetting(action, expected);
  }

  async setTimeScale(time_scale: TimeScale): Promise<void> {
    await this.setSetting({ "set-time-scale": { time_scale } }, undefined, this.shortcutTarget("time_scale"));
  }

  setAllAccessible(enabled: boolean): Promise<void> {
    return this.sendSetting(toggleSetting("all_accessible", enabled));
  }

  setQualityLimit(quality: string | null, expected?: EditGuard): Promise<DispatchResult> {
    return this.setSetting({ "set-quality-limit": { quality } }, expected);
  }

  setSolver(solver: LpSolver): Promise<void> {
    return this.sendSetting({ "set-solver": { solver } });
  }

  setMiningProductivity(productivity: number): Promise<void> {
    return this.sendSetting({ "set-mining-productivity": { productivity } });
  }

  // ── 里程碑 / 配方产能 ────────────────────────────────────────────

  addMilestone(node: Accessible, unlocked = true, expected?: EditGuard): Promise<void> {
    return this.sendSetting({ "add-milestone": { node, unlocked } }, expected);
  }

  setMilestoneUnlocked(node: Accessible, unlocked: boolean): Promise<void> {
    return this.sendSetting({ "set-milestone-unlocked": { node, unlocked } });
  }

  removeMilestone(node: Accessible): Promise<void> {
    return this.sendSetting({ "remove-milestone": { node } });
  }

  /** 把里程碑重置为默认（实验室输入的科技瓶物品，全部解锁）。 */
  async setDefaultMilestones(): Promise<void> {
    await this.setSetting("set-default-milestones");
  }

  /** 里程碑节点按依赖拓扑排序（依赖在前）的当前结果；供里程碑列表按序展示。 */
  orderedMilestones = $state<Milestone[] | null>(null);
  async refreshOrderedMilestones(): Promise<void> {
    const generation = ++this.milestonesGeneration;
    const project = this.selectedProjectId;
    if (project == null) {
      this.orderedMilestones = null;
      return;
    }
    try {
      const milestones = await milestonesOrdered(project, this.settingsOwner.target);
      if (generation === this.milestonesGeneration && project === this.selectedProjectId) this.orderedMilestones = milestones;
    } catch {
      if (generation === this.milestonesGeneration && project === this.selectedProjectId) this.orderedMilestones = null;
    }
  }

  /** 产能视图（自动 + 用户覆盖），供项目设置面板按来源区分展示。 */
  productivityInfo = $state<ProductivityView | null>(null);
  async refreshProductivity(): Promise<void> {
    const generation = ++this.productivityGeneration;
    const project = this.selectedProjectId;
    if (project == null) {
      this.productivityInfo = null;
      return;
    }
    try {
      const info = await productivity(project, this.settingsOwner.target);
      if (generation === this.productivityGeneration && project === this.selectedProjectId) this.productivityInfo = info;
    } catch {
      if (generation === this.productivityGeneration && project === this.selectedProjectId) this.productivityInfo = null;
    }
  }

  setIgnoreProductivity(ignore: boolean): Promise<void> {
    return this.sendSetting(toggleSetting("ignore_productivity", ignore));
  }

  setRecipeProductivity(recipe: string, productivity: number, expected?: EditGuard): Promise<void> {
    return this.sendSetting({ "set-recipe-productivity": { productivity: { recipe, productivity } } }, expected);
  }

  removeRecipeProductivity(recipe: string): Promise<void> {
    return this.sendSetting({ "remove-recipe-productivity": { recipe } });
  }

  setInfiniteTechLevel(tech: string, level: number, expected?: EditGuard): Promise<void> {
    return this.sendSetting({ "set-infinite-tech-level": { level: { tech, level } } }, expected);
  }

  removeInfiniteTechLevel(tech: string): Promise<void> {
    return this.sendSetting({ "remove-infinite-tech-level": { tech } });
  }

  // ── 工厂环境（星球/地表/主品质） ────────────────────────────────

  async setFactoryPlanet(planet: string | null): Promise<void> {
    const { project, factory } = this.requireFactory();
    await this.send({
      scope: "factory",
      action: { project, factory, action: { context: { "set-planet": { planet } } } },
    });
  }

  async setFactorySurface(surface: string | null): Promise<void> {
    const { project, factory } = this.requireFactory();
    await this.send({
      scope: "factory",
      action: { project, factory, action: { context: { "set-surface": { surface } } } },
    });
  }

  setProjectMajorQuality(quality: string, expected?: EditGuard): Promise<void> {
    return this.sendSetting({ "set-major-quality": { quality } }, expected);
  }

  async setStrictSource(strict: boolean): Promise<void> {
    const { project, factory } = this.requireFactory();
    await this.send({
      scope: "factory",
      action: { project, factory, action: { "set-strict-source": { strict } } },
    });
  }

  async setStrictSink(strict: boolean): Promise<void> {
    const { project, factory } = this.requireFactory();
    await this.send({
      scope: "factory",
      action: { project, factory, action: { "set-strict-sink": { strict } } },
    });
  }

  /** 采纳建议：新增对应机制并设置主项（机器由兼容回退自动推断）。 */
  async addSuggestion(candidate:{kind:string;name:string},destination?:MechanicScope,location?:Location):Promise<void>{
    const scope:MechanicScope=destination??(this.selectedUniverseId!=null?{project:this.requireProject(),factory:this.selectedUniverseId,kind:'universe' as const}:this.requireFactory());
    const kind=({recipe:'recipe',resource:'mining','item-fuel':'item-fuel','virtual-science':'virtual-science',generator:'generator','fusion-reactor':'fusion-reactor','fusion-generator':'fusion-generator'} as Record<string,import('./types').MechanicKind>)[candidate.kind];
    if(!kind)throw new Error(`未知建议类型 ${candidate.kind}`);
    const result=await this.send(scope.kind==='universe'?{scope:'universe',action:{project:scope.project,universe:scope.factory,action:{'add-local-mechanic':{location:location??this.universeAddLocation,kind}}}}:{scope:'factory',action:{project:scope.project,factory:scope.factory,action:{'mechanic-list':{add:{kind}}}}});
    const id=result.created.mechanics.at(-1);if(id==null)return;
    const commands=this.mechanicCommands(scope);
    if(candidate.kind==='recipe')await commands.setRecipe(id,candidate.name);
    else if(candidate.kind==='resource')await commands.setResource(id,candidate.name);
    else if(candidate.kind==='generator'||candidate.kind==='fusion-generator')await commands.setGenerator(id,candidate.name);
    else if(candidate.kind==='fusion-reactor')await commands.setReactor(id,candidate.name);
    else await commands.setItem(id,candidate.name);
  }

  /** 克隆工厂（整份追加为新工厂）。 */
  async cloneFactory({ project, factory, kind }: MechanicScope, expected?: EditGuard): Promise<void> {
    if (kind === "universe") {
      const result = await this.send({
        scope: "project",
        action: { project, action: { "clone-universe": { universe: factory } } },
      }, expected);
      if (this.selectedProjectId === project) {
        await this.selectUniverse(result.created.universes.at(-1) ?? factory);
      }
      return;
    }
    const result = await this.send({
      scope: "project",
      action: { project, action: { "clone-factory": { factory } } },
    }, expected);
    if (this.selectedProjectId === project) {
      const created = result.created.factories[0];
      if (this.selectedProject?.factories.some(f => f.id === created)) await this.selectFactory(created);
    }
  }

  // ── 目标 ────────────────────────────────────────────────────────

  async addTarget(itemId: string, amount: number): Promise<void> {
    const { project, factory } = this.requireFactory();
    await this.send({
      scope: "factory",
      action: {
        project,
        factory,
        action: {
          flow: {
            "add-to-target": { flow: { Item: { id: itemId, quality: "normal" } }, amount },
          },
        },
      },
    });
  }

  async addTargetFlow(flow: import("./types").DualVar, amount: number): Promise<void> {
    const { project, factory } = this.requireFactory();
    await this.send({
      scope: "factory",
      action: { project, factory, action: { flow: { "add-to-target": { flow, amount } } } },
    });
  }

  /** 外部输入支持任意 DualVar 流（物品/流体/实体/电/热/火箭运力…）。 */
  async addExternalInputFlow(
    flow: import("./types").DualVar, penalty: number,
    { project, factory } = this.requireFactory(), expected?: EditGuard,
  ): Promise<DispatchResult> {
    return this.send({
      scope: "factory",
      action: {
        project,
        factory,
        action: {
          "external-input": {
            add: { input: { id: 0, flow, penalty } },
          },
        },
      },
    }, expected);
  }

  async removeExternalInput(input: ExternalInputId): Promise<void> {
    const { project, factory } = this.requireFactory();
    await this.send({
      scope: "factory",
      action: {
        project,
        factory,
        action: { "external-input": { remove: { input } } },
      },
    });
  }

  /** 更改已有外部输入的流（不改变惩罚系数）。 */
  async setExternalInputFlow(
    input: ExternalInputId,
    flow: import("./types").DualVar,
    { project, factory } = this.requireFactory(), expected?: EditGuard,
  ): Promise<DispatchResult> {
    return this.send({
      scope: "factory",
      action: {
        project,
        factory,
        action: { "external-input": { "set-flow": { input, flow } } },
      },
    }, expected);
  }

  async reorderExternalInputs(order: ExternalInputId[]): Promise<void> {
    const {project, factory} = this.requireFactory();
    await reorderIds(order,
      () => this.document?.projects.find(p => p.id === project)?.factories.find(f => f.id === factory)?.external_inputs ?? [],
      (input, position) => this.send({scope: 'factory', action: {
        project, factory, action: {'external-input': {reorder: {input, position}}},
      }}));
  }

  async setExternalInputPenalty(
    input: ExternalInputId, penalty: number,
    { project, factory } = this.requireFactory(), expected?: EditGuard,
  ): Promise<DispatchResult> {
    return this.send({
      scope: "factory",
      action: {
        project,
        factory,
        action: { "external-input": { "set-penalty": { input, penalty } } },
      },
    }, expected);
  }

  universeSolving = $state(false);
  private universeOperationVersion = 0;

  universeAddLocation = $state<Location>({kind: 'planet', name: 'nauvis'});
  /** Stable physical identity for cards and filters; numerical changes remain observable. */
  mechanicEnvironmentKey(scope: MechanicScope): string {
    if (scope.kind === 'universe') return this.universeSignatures.get(`${scope.project}:${scope.factory}`)?.key ?? '';
    const project = this.document?.projects.find(p => p.id === scope.project);
    return JSON.stringify([project?.context_id ?? this.effectiveContextId,
      this.flowEnvironment(project, project?.factories.find(f => f.id === scope.factory))]);
  }

  private universePreviewCache = new Map<string, { signature: string | undefined; promise: Promise<UniversePreview> }>();
  loadUniversePreview(project: number, universe: number): Promise<UniversePreview> {
    const key = JSON.stringify([project, universe, this.effectiveContextId]);
    const signature = this.universeSignatures.get(`${project}:${universe}`)?.key;
    const cached = this.universePreviewCache.get(key);
    if (cached && cached.signature === signature) return cached.promise;
    if (this.universePreviewCache.size > 8) this.universePreviewCache.clear();
    const entry = { signature, promise: universePreview(project, universe).catch(error => {
      if (this.universePreviewCache.get(key) === entry) this.universePreviewCache.delete(key);
      throw error;
    }) };
    this.universePreviewCache.set(key, entry);
    return entry.promise;
  }
  private mechanicDestination({project, factory, kind}: MechanicScope) {
    const p = this.document?.projects.find(p => p.id === project);
    if (kind === 'universe') {
      const document = p?.universes?.find(u => u.id === factory);
      return document && {kind, document} as const;
    }
    const document = p?.factories.find(f => f.id === factory);
    return document && {kind, document} as const;
  }
  mechanicFactory(scope: MechanicScope) {
    const source = this.mechanicDestination(scope);
    if (!source) return null;
    return source.kind === 'universe' ? universeView(source.document) : source.document;
  }
  dispatchUniverse(project: ProjectId, universe: UniverseId, action: UniverseAction, expected?: EditGuard) {
    // Only a new solve or a published change of the selected scope's inputs
    // supersedes its in-flight solve. Reorders and rejected edits may produce
    // no result of their own, and this write can even target another tab.
    return this.send({scope:'universe', action:{project, universe, action}}, expected);
  }
  /** Scope captured once; a universe projection never becomes the selected factory. */
  mechanicCommands(scope: MechanicScope = this.requireFactory(), expected?: EditGuard): MechanicCommands {
    return new MechanicCommands({
      getFactory: scope => this.mechanicDestination(scope)?.document ?? null,
      universeAddLocation: () => this.universeAddLocation,
      send: message => message.scope === 'universe'
        ? this.dispatchUniverse(message.action.project, message.action.universe, message.action.action, expected)
        : this.send(message, expected),
    }, scope);
  }

  // ── 自动规划偏好（项目级全局） ──────────────────────────────────

  planningMessage(action: PlanningAction): Promise<void>;
  planningMessage(action: PlanningAction, expected: EditGuard): Promise<DispatchResult>;
  planningMessage(action: PlanningAction, expected?: EditGuard): Promise<void | DispatchResult> {
    if (!expected) return this.sendSetting({ planning: action });
    return this.setSetting({ planning: action }, expected);
  }

  async setAlternativeCount(count: number): Promise<void> {
    await this.planningMessage({ "set-alternative-count": { count } });
  }

  async setIgnoreSurfaceConditions(ignore: boolean): Promise<void> {
    await this.setSetting(toggleSetting("ignore_surface_conditions", ignore),
      undefined, this.shortcutTarget("ignore_surface_conditions"));
  }

  async setPreserveExistingMechanics(preserve: boolean): Promise<void> {
    await this.setSetting(toggleSetting("preserve_existing_mechanics", preserve),
      undefined, this.shortcutTarget("preserve_existing_mechanics"));
  }

  async addMachinePreference(machine: IdWithQuality): Promise<void> {
    await this.planningMessage({
      "add-machine-preference": { machine: { id: machine.id, quality: machine.quality } },
    });
  }

  async removeMachinePreference(machine: IdWithQuality): Promise<void> {
    // 必须传完整品质：runtime 按 IdWithQuality 精确匹配删除
    // （历史 bug：硬编码 normal 导致带品质的机器偏好删不掉）。
    await this.planningMessage({
      "remove-machine-preference": { machine: { id: machine.id, quality: machine.quality } },
    });
  }

  async addEnumeratedModule(module: string, quality = "normal"): Promise<void> {
    await this.planningMessage({
      "add-enumerated-module": { module: { id: module, quality } },
    });
  }

  async removeEnumeratedModule(module: IdWithQuality): Promise<void> {
    // 必须传完整品质：runtime 按 IdWithQuality 精确匹配删除。
    // 历史 bug：硬编码 quality="normal" 导致带品质的插件（如 applyBestModules
    // 用主品质添加的 legendary）永远删不掉。
    await this.planningMessage({
      "remove-enumerated-module": { module: { id: module.id, quality: module.quality } },
    });
  }

  /**
   * 使用最佳插件：用「每个插件类别中 tier 最高的插件」整体替换枚举插件列表。
   *
   * 走一条项目级消息而不是前端编排（旧实现是 `best_modules` 只读命令 +
   * 可达性过滤 + 逐条 add/remove 消息，N 次 dispatch）：后端解析最佳集合、
   * 按可达性过滤并统一 finish（递增 revision、落盘、重解全部工厂）。
   *
   * `quality` 必须由调用方给出，后端不做推断——品质是特殊维度，「解锁某品质」
   * 不等于「能大规模量产该品质的插件」。界面按钮传当前工厂的主品质。
   */
  async applyBestModules(quality: string): Promise<void> {
    await this.planningMessage({ "use-best-modules": { quality } });
  }

  /** Create the selected beacon plan atomically; no positional follow-up write. */
  addEnumeratedBeacon(beacon: IdWithQuality): Promise<void> {
    return this.planningMessage({ "add-enumerated-beacon-with-prototype": { beacon } });
  }

  async removeEnumeratedBeacon(index: number): Promise<void> {
    await this.planningMessage({ "remove-enumerated-beacon": { beacon: index } });
  }

  async setEnumeratedBeaconStrategy(index: number, strategy: BeaconLayoutStrategy): Promise<void> {
    await this.planningMessage({
      "set-enumerated-beacon-strategy": { beacon: index, strategy },
    });
  }

  async getSelectedFactoryBlueprintCatalog(manual = false): Promise<BlueprintLogisticsCatalog> {
    const project = this.selectedProjectId;
    const factory = this.selectedFactoryId;
    if (project === null || factory === null) {
      throw new Error("请先选择一个普通工厂后再配置蓝图。");
    }
    return getBlueprintLogisticsCatalog(project, factory, manual);
  }

  async generateSelectedFactoryBlueprint(
    options: BlueprintGenerateOptions = {},
  ): Promise<BlueprintExportResult> {
    const project = this.selectedProjectId;
    const factory = this.selectedFactoryId;
    if (project === null || factory === null) {
      throw new Error("请先选择一个普通工厂后再生成蓝图。");
    }
    return generateFactoryBlueprint(project, factory, options);
  }

  /** 编辑枚举插件塔方案的插件配置（插件塔数量/共享/塔内插件等，完整 ModuleAction）。 */
  async enumeratedBeaconModule(
    index: number,
    action: import("./types").ModuleAction,
  ): Promise<void> {
    await this.planningMessage({
      "enumerated-beacon-module": { beacon: index, action },
    });
  }

  recompute(): Promise<void> {
    return this.requestFactorySolve("recompute");
  }

  async autoPlan(): Promise<void> {
    const workspace = this.workspace;
    this.autoPlanningLocally = true;
    try {
      await this.requestFactorySolve("auto-plan");
    } finally {
      if (this.workspace === workspace) this.autoPlanningLocally = false;
    }
  }

  private async requestFactorySolve(solve: "recompute" | "auto-plan"): Promise<void> {
    const { project, factory } = this.requireFactory();
    const version = this.contextGenerations.get(project);
    const scope = this.analysisVersion({ project, factory });
    this.solving = { project, factory };
    const request = this.solving;
    try {
      await this.send({ scope: "factory", action: { project, factory, action: { solve } } });
    } catch (error) {
      // A rejection of the IPC call may arrive after a newer successful
      // event. It has no backend snapshot. Compare the exact input version
      // captured above, even for a full update without a revision cursor.
      await this.refresh().catch(() => {});
      if (request === this.solving) {
        this.solving = null;
        if (this.selectedProjectId === project && this.selectedFactoryId === factory
            && this.selectedUniverseId == null && version === this.contextGenerations.get(project)
            && scope != null && scope === this.analysisVersion({ project, factory })) {
          this.solveDiagnostic = diagnosticFrom(error);
          this.solveError = this.solveDiagnostic.message;
        }
      }
      throw error;
    }
  }

  // ── 派生访问 ────────────────────────────────────────────────────

  /** The editable project defaults never contain a factory's local values. */
  get projectDefaults() {
    return (
      this.document?.projects.find((project) => project.id === this.selectedProjectId) ?? null
    );
  }

  projectFor({ project, factory, kind }: MechanicScope) {
    const defaults = this.document?.projects.find(p => p.id === project);
    if (!defaults) return null;
    const scope = scopeDocument(defaults, kind === "universe" ? { universe: factory } : { factory });
    return effectiveProject(defaults, scope?.overrides);
  }

  get selectedFactory() {
    const project = this.selectedProject;
    return (
      project?.factories.find((factory) => factory.id === this.selectedFactoryId) ?? null
    );
  }

  get selectedUniverse() {
    const project = this.selectedProject;
    return (
      project?.universes?.find((universe) => universe.id === this.selectedUniverseId) ?? null
    );
  }

  /** 绑定原型查询及其异步回执。相同 ID 重新加载后也不能复用旧设备参数。 */
  get prototypeKey(): string {
    return `${this.detailGeneration}:${this.effectiveContextId}`;
  }

  /** 与 Runtime::installed 一致。只有未绑定项目跟随激活上下文，
   *  固定 ID 即使缺失也不能改用另一套原型。 */
  get effectiveContextId(): string {
    const project = this.selectedProject;
    return project ? project.context_id ?? this.activeContext?.id ?? "" : "";
  }

  /** 保留有效选择；有项目/工厂时始终补全选择，只有列表为空时才为 null。 */
  private pruneSelection(): void {
    const projects = this.document?.projects ?? [];
    const project = projects.find((entry) => entry.id === this.selectedProjectId) ?? projects[0];
    const projectId = project?.id ?? null;
    const factories = project?.factories ?? [];
    const universes = project?.universes ?? [];
    const universeSelected = universes.some((entry) => entry.id === this.selectedUniverseId);
    const factory = universeSelected
      ? null
      : factories.find((entry) => entry.id === this.selectedFactoryId) ?? factories[0];
    const factoryId = factory?.id ?? null;
    if (projectId !== this.selectedProjectId || factoryId !== this.selectedFactoryId) {
      this.selectedMechanic = null;
    }
    this.selectedProjectId = projectId;
    this.selectedFactoryId = factoryId;
    if (!universeSelected) {
      this.selectedUniverseId = null;
    }
  }

  private requireProject(): ProjectId {
    const project = this.selectedProjectId;
    if (project == null) throw new Error("没有选中的项目");
    return project;
  }

  private requireFactory(): { project: ProjectId; factory: FactoryId } {
    const project = this.requireProject();
    const factory = this.selectedFactoryId;
    if (factory == null) throw new Error("没有选中的工厂");
    return { project, factory };
  }
}

export const runtime = new RuntimeStore();
