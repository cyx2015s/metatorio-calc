import { discoverGames, factorioService } from "./games.svelte";
import { editorFacts } from "./client";
import { reorderIds } from '../reorder.ts';
import { SvelteMap } from 'svelte/reactivity';
import {onUniverseSolveResult,onUniverseSolveError} from './client';
import {sameImplicitSources} from '$lib/mechanics/factory-signature';
import {solveVersions, type ScopeVersions} from './solve-versions';
import { mergeDocument } from './snapshot';
import { mechanicFlowSettings } from './flow-settings';
import { effectiveProject, scopeDocument, type DirectSetting } from './project-settings';
import { locationKey, universeView } from "$lib/mechanics/located";
import { chooseLocation, initialLocations, planetChoices, type LocationChange } from "$lib/mechanics/universe-locations";
import { isCargoKind } from "$lib/mechanics/presentation";
import { indexProcesses } from "$lib/mechanics/processes";
import { MechanicCommands, scopeMessage, scopeTarget, type MechanicScope } from "./mechanic-commands";
import { tableMessage } from "./table-message";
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
import {
  MechanicFlowCache, MechanicFlowPages, checkedSources, type RowPreview,
} from "$lib/mechanic-filter";
import { diagnosticFrom } from "$lib/diagnostic";
import type { AnalysisScope, Budget_Deserialize, InspectionControl, SettingKey } from "./bindings";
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
  milestonesOrdered,
  productivity,
  implicitSources,
  mechanicPreviewBatch,
  universeSources,
  solveUniverse,
  getBlueprintLogisticsCatalog,
  generateFactoryBlueprint,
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
  ContextInfo,
  ContextList,
  DispatchResult,
  FactoryContextAction,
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
  MechanicId,
  MechanicEntry,
  LocatedDualVar,
  Milestone,
  PlanningAction,
  ProductivityView,
  ProjectId,
  ProjectDocument,
  ProjectAction,
  SettingAction,
  SolveAction,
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

export type EditGuard = import("./bindings").EditGuard;

type PublishedCatalog = Awaited<ReturnType<typeof catalogIndex>>;
type CatalogStamp = PublishedCatalog["stamp"];
type CatalogSource = { session: string; id: string; stamp?: CatalogStamp };

function sameStamp(a?: CatalogStamp, b?: CatalogStamp): boolean {
  return a === b || (!!a && !!b && a.installation === b.installation && a.locale === b.locale);
}

function planKey(project: ProjectId | null, factory: FactoryId | null, universe?: UniverseId | null) {
  return `${universe != null ? "universe:" : ""}${project}:${universe ?? factory}`;
}

// A file binding authorizes an in-place save. Validate the entire list
// against the same World publication before changing the cursor or paths.
function projectFiles(document: AppDocument, reply: Awaited<ReturnType<typeof syncDocument>>) {
  if (!Array.isArray(reply.dirty_projects) || !Array.isArray(reply.project_paths)) return;
  const live = new Set(document.projects.map(p => p.id));
  const dirty = new Set<ProjectId>();
  for (const id of reply.dirty_projects) {
    if (!live.has(id) || dirty.has(id)) return;
    dirty.add(id);
  }
  const paths = new Map<ProjectId, string>();
  for (const pair of reply.project_paths) {
    if (!Array.isArray(pair) || pair.length !== 2) return;
    const [id, path] = pair;
    if (!live.has(id) || paths.has(id) || typeof path !== "string" || !path) return;
    paths.set(id, path);
  }
  return {dirty, paths};
}

// A successful read may be shared across quality changes. Missing data and
// failed requests can be retried. A late failure cannot evict a new request.
function prototypeReads<Args extends unknown[], T>(load: (...args: Args) => Promise<T | null>) {
  const cache = new Map<string, Promise<T | null>>();
  return {
    read(...args: Args) {
      const key = JSON.stringify(args);
      const found = cache.get(key);
      if (found) return found;
      const result = load(...args).catch(() => null).then(value => {
        if (value == null && cache.get(key) === result) cache.delete(key);
        return value;
      });
      cache.set(key, result);
      return result;
    },
    clear: () => cache.clear(),
  };
}

class RuntimeStore {
  // Published documents are immutable. Only the root is reactive. Never
  // wrap all entries in proxies or mutate a previously accepted snapshot.
  document = $state.raw<AppDocument | null>(null);
  inspectionCatalog = $state.raw<InspectionControl[]>([]);
  // A dispatch receipt can be newer than the document actually on screen.
  // Until a full publication arrives there is no accepted cursor.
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
  // Published by the host with the document, even on a same-revision save.
  private projectPaths = $state.raw<Map<ProjectId, string>>(new Map());
  private dirtyProjects = $state.raw<ReadonlySet<ProjectId>>(new Set());
  solve = $state<SolveResult | null>(null);
  solveError = $state<string | null>(null);
  solveDiagnostic = $state<RuntimeDiagnostic | null>(null);
  /** 求解结果缓存：`${project}:${factory}` → 结果，切换项目/工厂时恢复。 */
  private solveCache = new Map<string, SolveResult>();
  private contextGenerations = new Map<ProjectId, number>();
  private refreshGeneration = 0;
  private refreshTask: Promise<void> | null = null;
  private progressProbe?: { session: string; task: Promise<void> };
  private pendingSends = 0;
  private implicitGeneration = 0;
  private milestonesGeneration = 0;
  private productivityGeneration = 0;
  private accessibilityGeneration = $state(0);
  revision = $state(0);
  busy = $state(false);
  openingProjectPath = $state<string | null>(null);
  fileOpenNotice = $state<string | null>(null);
  readonly fileOpenWarnings = new SvelteMap<string, string[]>();
  private fileOpenQueue: Promise<unknown> = Promise.resolve();
  private nativeOpenTask: Promise<void> | null = null;
  private nativeOpenPending = false;
  // A solve event can belong to MCP or a coalesced read. Only the local
  // dispatch receipt can retire its own request, including on hidden tabs.
  private readonly factoryRequests = new SvelteMap<string, { project: ProjectId; notified: boolean }>();
  /** 本地请求从提交跟踪到回执，事件也能显示由 MCP 发起的规划。
   *  普通工厂和宇宙工厂可能同号，后台重算不占用规划按钮。 */
  private readonly localPlans = new SvelteMap<string, symbol>();
  private autoPlanProgressByFactory = $state<Record<string, AutoPlanProgress>>({});
  private latestAutoPlanRuns = new Map<string, { id: number; finished: boolean }>();

  private get selectedPlanKey() {
    return planKey(this.selectedProjectId, this.selectedFactoryId, this.selectedUniverseId);
  }

  get autoPlanProgress(): AutoPlanProgress | null {
    return this.autoPlanProgressByFactory[this.selectedPlanKey] ?? null;
  }

  get autoPlanning(): boolean {
    return this.localPlans.has(this.selectedPlanKey) || this.autoPlanProgress !== null;
  }
  lastError = $state<string | null>(null);
  lastDiagnostic = $state<RuntimeDiagnostic | null>(null);

  private setOperationError(error: unknown): void {
    this.lastDiagnostic = diagnosticFrom(error);
    this.lastError = this.lastDiagnostic.message;
  }
  ready = $state(false);
  /** 撤销/重做可用性（随文档一同发布）。 */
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

  private registeredContexts = $state.raw<ContextInfo[]>([]);
  profileCompilers = $state<ContextList["profile_compilers"]>([]);
  private activeContextId = $state<string | null>(null);
  private catalogStamps = $state.raw<ReadonlyMap<string, CatalogStamp>>(new Map());
  readonly contexts = $derived(this.registeredContexts.map(entry => ({
    ...entry, active: entry.id === this.activeContextId, loaded: this.catalogStamps.has(entry.id),
  })));
  readonly activeContext = $derived(this.contexts.find(entry => entry.id === this.activeContextId) ?? null);
  readonly effectiveContext = $derived(this.contexts.find(entry => entry.id === this.effectiveContextId) ?? null);
  readonly hasGameData = $derived(this.catalogStamps.has(this.effectiveContextId));
  readonly missingProjectContext = $derived(!!this.selectedProject?.context_id && !this.hasGameData && !this.effectiveContext);
  contextBusy = $state(false);
  contextError = $state<string | null>(null);

  /** 图标缓存：`type/name` → blob URL（或 null 表示无图标）。 */
  private icons = new IconCache(loadIcon);
  /** 图标缓存失效版本：缓存清空/目录加载后自增，驱动 <Icon> 组件重新拉取，
   *  修复"总流平衡等面板偶发首字母占位"（瞬时 null 被缓存后不再刷新）。 */
  iconRevision = $state(0);
  private contextListRequest = 0;
  private details = prototypeReads(prototypeDetail);
  private editing = prototypeReads(editorFacts);
  private detailGeneration = $state(0);
  // One cache per kind of result. Pages collect only misses and never mix
  // factory and universe positions, even when the saved IDs are identical.
  private rowPreviews = new MechanicFlowCache<RowPreview>();
  private sourceLists = new MechanicFlowCache<LocatedDualVar[]>(8);
  private pages = new MechanicFlowPages(mechanicPreviewBatch);
  private lastEnvironments = new Map<string, string>();
  private flowPositions = new WeakMap<FactoryDocument['mechanics'] | UniverseDocument['mechanics'], Map<number, number>>();
  private flowSettings = new WeakMap<ProjectDocument, Map<string, { stamp: string; value: string }>>();
  private implicitFactoryQuality = $state.raw<ReadonlyMap<string, number>>();
  private implicitUniverseQuality = $state.raw<ReadonlyMap<string, number>>();
  flowRevision = $state(0);

  /** 匹配本地化缓存的生命周期。整份替换，避免为每个目录与工序选项建立深层代理。 */
  catalogIndex = $state.raw<PublishedCatalog | null>(null);
  readonly processes = $derived(indexProcesses(this.catalogIndex?.processes ?? [],
    (kind, name) => this.localizedName(kind, name), this.catalogIndex?.entries));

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
    await onAutoPlanProgress(progress => this.withSolveSession(progress.session, () => {
      const key = planKey(progress.project, progress.target.factory ?? null, progress.target.universe);
      const latest = this.latestAutoPlanRuns.get(key);
      if (latest && (progress.run_id < latest.id ||
          (progress.run_id === latest.id && latest.finished))) return;
      this.latestAutoPlanRuns.set(key, { id: progress.run_id, finished: !progress.running });
      if (progress.running) this.autoPlanProgressByFactory[key] = progress;
      else delete this.autoPlanProgressByFactory[key];
    }, "progress"));
    onUniverseSolveResult(result => this.withSolveSession(result.session, () => {
      this.publishUniverseSolve(result);
    }));
    onUniverseSolveError(error => this.withSolveSession(error.session, () => {
      if ((error.context_generation ?? undefined) !== this.contextGenerations.get(error.project)) return;
      if (this.selectedProjectId !== error.project || this.selectedUniverseId !== error.universe) return;
      if (!this.currentUniverseRevision(error)) return;
      this.universeOperationVersion++;
      this.universeSolveDiagnostic = diagnosticFrom(error.message);
      this.universeSolveError = this.universeSolveDiagnostic.message;
      this.universeSolving = false;
    }));
    onSolveResult(result => this.withSolveSession(result.session, () => {
      const key = `${result.project}:${result.factory}`;
      const version = this.factorySignatures.get(key);
      if (!version || result.revision < version.since) return;
      if (!this.currentGame(result)) return;
      this.solveCache.set(key, result);
      const request = this.factoryRequests.get(key);
      if (request) request.notified = true;
      if (this.selectedUniverseId == null && this.selectedProjectId === result.project && this.selectedFactoryId === result.factory) {
        this.solve = result;
        this.solveError = null;
        this.solveDiagnostic = null;
      }
    }));
    onSolveError(message => this.withSolveSession(message.session, () => {
      if ((message.context_generation ?? undefined) !== this.contextGenerations.get(message.project)) return;
      if (message.project !== this.selectedProjectId || message.factory !== this.selectedFactoryId || this.selectedUniverseId != null) return;
      const key = `${message.project}:${message.factory}`;
      const version = this.factorySignatures.get(key);
      if (!version || message.revision < version.since) return;
      const request = this.factoryRequests.get(key);
      if (request) request.notified = true;
      this.solveDiagnostic = diagnosticFrom(message);
      this.solveError = this.solveDiagnostic.message;
    }));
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
    // A null notification requests a fresh read of file bindings and dirty
    // status. A successful save need not change any document field.
    const subscribed = onDocumentChanged((revision) => {
      if (typeof revision === 'number') {
        this.revision = Math.max(this.revision, revision);
        if (this.document && revision <= this.publishedRevision) return;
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
    // A write during subscription may have no listener yet. Capture the
    // initial document after registration, including any such writes.
    await subscribed.catch(error => this.setOperationError(error));
    await discoverGames().catch(error => this.setOperationError(error));
    try {
      await this.refresh();
      // Context metadata can arrive later than the directory itself.
      await Promise.all([this.refreshContexts(), this.loadCatalogIndex()]);
    } catch (error) {
      this.setOperationError(error);
    }
    this.ready = true;
    this.refreshOrderedMilestones().catch(() => {});
    // 首屏也要拉取与项目/工厂相关、但只在 dispatch 后刷新的派生数据；
    // 否则重新打开应用后「环境自带」外部输入与产能视图会直到第一次编辑才出现。
    this.refreshProductivity().catch(() => {});
    this.refreshImplicitSources().catch(() => {});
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
            try {
              await this.refreshSnapshot(generation);
            } catch (error) {
              // A newer notification shares this task. Read it from the last
              // accepted base even if the obsolete request failed.
              if (generation === this.refreshGeneration) throw error;
            }
          } while (generation !== this.refreshGeneration);
        } finally {
          this.refreshTask = null;
        }
      })();
    }
    return this.refreshTask;
  }

  // The event identifies its source, never the active workspace. A new
  // session can send a result before its document notification, even at
  // the same revision. Publish only after sync confirms that session.
  private async withSolveSession(
    session: string, publish: () => void, kind: "solve" | "progress" = "solve",
  ): Promise<void> {
    try {
      if (kind === "solve") {
        // Even a pending progress probe may predate this result.
        await this.refresh();
      } else if (session !== this.session) {
        // Coalesce a burst from one unknown session. Keep at most one
        // probe, so late progress from a retired job does not poll IPC.
        if (!this.progressProbe || this.progressProbe.session !== session) {
          this.progressProbe = { session, task: this.refresh() };
        }
        await this.progressProbe.task;
      }
    } catch (error) {
      if (this.progressProbe?.session === session) this.progressProbe = undefined;
      if (session === this.session) this.setOperationError(error);
      return;
    }
    if (session === this.session) publish();
  }

  private async refreshSnapshot(generation: number): Promise<void> {
    const base = this.document ? this.publishedRevision : null;
    const beforeFactory = this.factorySignatures;
    const beforeUniverse = this.universeSignatures;
    let reply = await syncDocument(base);
    if (generation !== this.refreshGeneration) return;
    // A full copy from a new runtime can restart at a lower revision.
    // Never splice the other session's row or versions into this one.
    const merge = () => {
      if (!Array.isArray(reply.catalog_stamps)
          || !(reply.active_context === null || typeof reply.active_context === "string")) return;
      if (reply.inspection_catalog !== undefined &&
          (reply.update?.kind !== 'full' || !Array.isArray(reply.inspection_catalog))) return;
      const newSession = !!this.session && this.session !== reply.session;
      const shared = newSession ? mergeDocument(null, null, reply) : mergeDocument(this.document, base, reply);
      if (!shared) return;
      const files = projectFiles(shared, reply);
      if (!files) return;
      const versions = solveVersions(shared, reply, beforeFactory, beforeUniverse);
      if (versions) return {shared, newSession, files, ...versions};
    };
    let publication = merge();
    if (!publication) {
      // Reject malformed data before publishing *any* cursor, history or guard.
      reply = await syncDocument(null);
      if (generation !== this.refreshGeneration) return;
      if (reply.update?.kind !== 'full') throw new Error('未收到完整的工程快照');
      publication = merge();
      if (!publication) throw new Error('工程快照版本过旧或数据不完整，请重新加载');
    }
    const {shared, newSession, factories: afterFactory, universes: afterUniverse} = publication;
    const games = new Map(reply.context_generations);
    const offline = new Map(reply.offline_generations);
    if (this.publishedRevision !== reply.revision || this.session !== reply.session
        || this.contextGenerations.size !== games.size
        || reply.context_generations?.some(([key, version]) => this.contextGenerations.get(key) !== version)
        || this.offlineGenerations.size !== offline.size
        || reply.offline_generations?.some(([key, version]) => this.offlineGenerations.get(key) !== version)) {
      this.publication++;
    }
    const previousCatalog = this.catalogSource();
    this.publishedRevision = reply.revision;
    this.session = reply.session;
    this.activeContextId = reply.active_context;
    if (reply.catalog_stamps.length !== this.catalogStamps.size
        || reply.catalog_stamps.some(([id, stamp]) => !sameStamp(stamp, this.catalogStamps.get(id)))) {
      this.catalogStamps = new Map(reply.catalog_stamps);
    }
    this.projectPaths = publication.files.paths;
    this.dirtyProjects = publication.files.dirty;
    // The catalog belongs to the accepted session. Only a full frame
    // replaces it, including a workspace with no installed controls.
    if (reply.update.kind === 'full') this.inspectionCatalog = reply.inspection_catalog ?? [];
    this.implicitFactoryQuality = reply.implicit_factory_quality?.length
      ? new Map(reply.implicit_factory_quality.map(([p, f, level]) => [`${p}:${f}`, level]))
      : undefined;
    this.implicitUniverseQuality = reply.implicit_universe_quality?.length
      ? new Map(reply.implicit_universe_quality.map(([p, u, level]) => [p + ':' + u, level]))
      : undefined;
    this.offlineGenerations = offline;
    // The active game can be replaced without a document edit, including
    // while a solve event is queued. Always process a 'current' receipt too.
    this.updateGameVersions(games, newSession);
    this.history = reply.history;
    if (newSession || reply.revision >= this.revision) this.revision = reply.revision;
    this.factorySignatures = afterFactory;
    this.universeSignatures = afterUniverse;
    if (!this.document) {
      // An event may have triggered the very first sync during init().
      this.document = shared;
      this.pruneSelection();
      return;
    }
    if (shared === this.document && beforeFactory === afterFactory && beforeUniverse === afterUniverse) {
      this.updateCatalog(previousCatalog);
      return;
    }
    const {update} = reply;
    // mergeDocument only accepts setting or owner changes in a full frame.
    // Partial replies keep the same fields, even when a row lifts an implicit
    // quality floor. Those floors and catalog generations were refreshed above.
    const beforeReads = update.kind === 'full' ? this.settingsReadKeys() : undefined;
    const previousProject = this.selectedProjectId;
    const previousDefaults = this.projectDefaults;
    const previousFactory = this.selectedFactoryId;
    this.document = shared;
    for (const key of this.factoryRequests.keys()) {
      if (!afterFactory.has(key)) this.factoryRequests.delete(key);
    }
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
    const projectChanged = this.pruneSelection();
    if (projectChanged || beforeUniverse.get(selectedKey) !== afterUniverse.get(selectedKey)) {
      this.clearUniverseSolve();
    }
    if (beforeReads) {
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
    }
    const selectionChanged = projectChanged || previousFactory !== this.selectedFactoryId;
    if (selectionChanged) this.restoreSolveForSelection();
    // A scalar patch can change a price but never a flow. Other updates
    // preserve the explicit list by reference unless it actually changed.
    if (selectionChanged || (update.kind !== "scalar"
        && !sameImplicitSources(previousDefaults, this.projectDefaults, this.selectedFactoryId))) {
      this.refreshImplicitSources().catch(() => {});
    }
    this.updateCatalog(previousCatalog);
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
    const solve = message.scope === "edit" && "solve" in message.action.action ? message.action.action.solve : null;
    // A draft or picker owns its original guard. An immediate button still
    // needs the publication the user saw before crossing the IPC boundary.
    const guard = expected ?? (message.scope === "application" || message.scope === "history"
      || solve === "recompute"
      ? null : this.captureEdit(message.action.project));
    return this.commitDispatch(() => dispatch(message, guard), solve ? "solve" : "banner");
  }

  async applyFrontier(runId: string, index: number, expected: Budget_Deserialize[]): Promise<DispatchResult> {
    return this.commitDispatch(() => applyFrontier(runId, index, expected), "modal");
  }

  private async commitDispatch(
    operation: () => Promise<DispatchResult>, feedback: "banner" | "solve" | "modal",
  ): Promise<DispatchResult> {
    // A plan can change its own numerical inputs. A newer solve, selection
    // change or published result still wins over a late planning receipt.
    const universeOperation = this.universeOperationVersion;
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
      if (result.notices?.length) {
        for (const command of result.commands) {
          if (typeof command === "object" && command["load-project"]) {
            this.rememberImportWarnings(command["load-project"].path, result.notices);
          }
        }
      }
      this.revision = Math.max(this.revision,result.revision);
      await this.refresh();
      checkWorkspace();
      if (result.universe_solve && (feedback !== "solve" || universeOperation === this.universeOperationVersion)) {
        this.publishUniverseSolve(result.universe_solve, result.revision);
      }
    } catch (error) {
      if (workspace !== this.workspace) throw error;
      // recompute / autoPlan 已按工厂展示失败原因，避免切换工厂后全局错误条仍显示上一次求解失败。
      if (feedback === "banner") this.setOperationError(error);
      if (feedback !== "solve" && diagnosticFrom(error).code === "stale-edit") await this.refresh().catch(() => {});
      throw error;
    } finally {
      this.busy = --this.pendingSends > 0;
    }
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
    const cursor = {session: this.session, revision: this.publishedRevision};
    const result = await this.commitDispatch(() => dispatch({scope: "history", action}, cursor), "banner");
    // A session-only step does not request a document selection change.
    if (result.history.focus && cursor.session === this.session && this.isCurrentStep(cursor.revision, result)) {
      await this.applyHistoryFocus(result.history.focus);
    }
  }

  // A later commit can update the host's reported revision while this
  // command runs its effects. Only follow the original single publication.
  private isCurrentStep(base: number, result: DispatchResult): boolean {
    return result.changed && result.revision === base + 1
      && result.revision === this.publishedRevision && result.revision === this.revision;
  }

  /** 撤销/重做后把选中态落到受影响对象上（删除类则落回第一个项目）。 */
  private async applyHistoryFocus(focus: HistoryFocus): Promise<void> {
    const projects = this.document?.projects ?? [];
    if (focus.project != null && projects.some((p) => p.id === focus.project)) {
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
    this.implicitSourcesCache = [];
    const project = this.selectedProjectId;
    const factory = this.selectedFactoryId;
    if (project == null || factory == null) return;
    try {
      const sources = await implicitSources(project, factory);
      if (generation === this.implicitGeneration && project === this.selectedProjectId && factory === this.selectedFactoryId) this.implicitSourcesCache = sources;
    } catch {
      if (generation === this.implicitGeneration && project === this.selectedProjectId && factory === this.selectedFactoryId) this.implicitSourcesCache = [];
    }
  }

  // ── 游戏上下文 ──────────────────────────────────────────────────

  private currentGame(result: SolveResult | UniverseSolveResult): boolean {
    return (result.report?.context_generation ?? undefined) === this.contextGenerations.get(result.project);
  }

  private updateGameVersions(next: Map<ProjectId, number>, newSession: boolean): void {
    const old = this.contextGenerations;
    this.contextGenerations = next;
    const projects = new Set([...old.keys(), ...next.keys()]);
    if (newSession) {
      this.workspace++;
      this.factoryRequests.clear();
      this.selectedMechanic = null;
      this.solveCache.clear();
      this.universeSolveCache.clear();
      this.localPlans.clear();
      this.autoPlanProgressByFactory = {};
      this.latestAutoPlanRuns.clear();
      this.refreshContexts().catch(() => {});
      // Also retire an offline editor with no installed game on either side.
      if (this.selectedProjectId != null) projects.add(this.selectedProjectId);
    }
    for (const project of projects) {
      if (!newSession && next.get(project) === old.get(project)) continue;
      for (const [key, result] of this.solveCache) if (result.project === project) this.solveCache.delete(key);
      for (const [key, result] of this.universeSolveCache) if (result.project === project) this.universeSolveCache.delete(key);
      if (old.has(project)) {
        for (const [key, request] of this.factoryRequests) {
          if (request.project === project) this.factoryRequests.delete(key);
        }
      }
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
      // A → B → A can advance the project's edit guard without changing
      // A's installation. Retire open pickers, keep the large index.
      this.detailGeneration++;
      this.orderedMilestones = this.productivityInfo = null;
      this.implicitSourcesCache = [];
      this.milestonesGeneration++;
      this.productivityGeneration++;
      const implicit = ++this.implicitGeneration;
      // Use the newly published selection if the document also changed.
      if (next.has(project)) queueMicrotask(() => {
        if (project !== this.selectedProjectId) return;
        void this.refreshOrderedMilestones();
        void this.refreshProductivity();
        if (implicit === this.implicitGeneration) void this.refreshImplicitSources();
      });
    }
  }

  /** Listing names and paths never changes a project binding or an edit guard. */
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
    this.registeredContexts = list.contexts;
    this.profileCompilers = list.profile_compilers;
  }

  private catalogSource(): CatalogSource {
    const id = this.effectiveContextId;
    return {session: this.session, id, stamp: this.catalogStamps.get(id)};
  }

  private updateCatalog(previous: CatalogSource): void {
    const next = this.catalogSource();
    const sameSource = previous.session === next.session && previous.id === next.id;
    if (sameSource && sameStamp(previous.stamp, next.stamp)) return;
    this.clearIconCache();
    if (sameSource && !previous.stamp) {
      // A cold load can install the store itself. Keep that read in flight
      // until its own stamp can be compared with the new publication.
      this.clearCatalogDetails();
    } else {
      this.clearCatalogCache();
      if (!sameSource) this.clearMechanicFlowCache();
    }
    // Only an explicit selection or a newly installed store starts IO.
    // An unrelated receipt must never loop on a missing installation.
    if (next.id && (!sameSource || next.stamp)) void this.loadCatalogIndex();
  }

  async loadDemoData(): Promise<void> {
    await this.runContext(async () => {
      await loadBundledDump();
      await Promise.all([this.refresh(), this.refreshContexts()]);
    });
  }

  async loadContextFromDump(path: string): Promise<void> {
    await this.runContext(async () => {
      await loadDump(path);
      this.clearIconCache();
      await Promise.all([this.refresh(), this.refreshContexts()]);
    });
  }

  async addProfile(base: string, rules: string): Promise<void> {
    await this.runContext(async () => {
      await installProfile(base, rules);
      await Promise.all([this.refresh(), this.refreshContexts()]);
    });
  }

  async loadContextFromExecutable(exe: string, modDir?: string | null): Promise<void> {
    await this.runContext(async () => {
      await loadGameContext(exe, modDir);
      this.clearIconCache();
      await Promise.all([this.refresh(), this.refreshContexts()]);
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

  /** 刷新失败或后续打开其他工程时保留尚未确认的迁移提示。 */
  private rememberImportWarnings(path: string, notices?: readonly RuntimeDiagnostic[]): void {
    if (!notices?.length) return;
    const previous = this.fileOpenWarnings.get(path) ?? [];
    this.fileOpenWarnings.set(path, [...new Set([...previous, ...notices.map(d => d.message)])]);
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
        this.rememberImportWarnings(opened.path, opened.notices);
        await this.refresh();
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
    const project = this.requireProject();
    if (this.projectSavePath(project) == null) return this.saveProjectAs();
    await this.send({ scope: "application", action: { "save-project": { project } } }, this.captureEdit(project));
    return true;
  }

  async saveProjectAs(): Promise<boolean> {
    const project = this.requireProject();
    // External clients can edit or replace the workspace while the native
    // file picker is open. Keep the identity the user chose to save.
    const expected = this.captureEdit(project);
    this.busy = true;
    try {
      const path = await pickProjectSavePath();
      if (!path) return false;
      await this.send({
        scope: "application",
        action: { "save-project-as": { project, path } },
      }, expected);
      return true;
    } catch (error) {
      this.setOperationError(error);
      throw error;
    } finally {
      this.busy = this.pendingSends > 0;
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
  private catalogLoad?: Promise<PublishedCatalog | null>;
  private catalogGeneration = 0;

  async loadCatalogIndex(): Promise<PublishedCatalog | null> {
    const contextId = this.effectiveContextId;
    if (!contextId) return null;
    if (this.catalogIndex) return this.catalogIndex;
    if (this.catalogLoad) return this.catalogLoad;
    const cold = !this.catalogStamps.has(contextId);
    const generation = this.catalogGeneration;
    const session = this.session;
    const isCurrent = () => generation === this.catalogGeneration && session === this.session
      && this.effectiveContextId === contextId;
    const request = (async () => {
      try {
        // One retry only if a different installation was observed while
        // reading. Never poll for a missing or unconfirmed catalog.
        for (let attempt = 0; attempt < 2; attempt++) {
          let index: PublishedCatalog;
          try {
            index = await catalogIndex(contextId);
          } catch (error) {
            // Rust can reject the old worker before it reaches serialization.
            if (!attempt && cold && isCurrent() && this.catalogStamps.has(contextId)) continue;
            throw error;
          }
          if (!isCurrent() || index.session !== session || index.context_id !== contextId || !index.stamp) return null;
          if (!attempt && !sameStamp(index.stamp, this.catalogStamps.get(contextId))) {
            // Cold loads install without a document event. A cheap receipt
            // confirms the index's own stamp and supplies the edit guard.
            await this.refresh();
          }
          const stamp = this.catalogStamps.get(contextId);
          if (!isCurrent() || !stamp) return null;
          if (!sameStamp(index.stamp, stamp)) continue;
          this.catalogIndex = index;
          this.iconRevision++;
          return index;
        }
        return null;
      } catch (error) {
        if (isCurrent()) this.setOperationError(error);
        return null;
      }
    })().finally(() => {
      if (this.catalogLoad === request) this.catalogLoad = undefined;
    });
    this.catalogLoad = request;
    return request;
  }

  getDetail(kind: string, name: string) {
    const provider = factorioService("browse").selected;
    if (!provider) return Promise.resolve(null);
    return this.details.read(this.effectiveContextId, kind, name, provider.id);
  }

  getDeviceFacts(kind: MechanicEntry['mechanic']['type'], name: string) {
    if (isCargoKind(kind)) return Promise.resolve(null);
    return this.editing.read(this.effectiveContextId, {device: kind}, name);
  }

  getEditorFacts(kind: "beacon" | "fluid", name: string) {
    return this.editing.read(this.effectiveContextId, kind, name);
  }

  /** Only cargo expansion reads orbital costs. Neither solution amounts
   * nor external supply prices change any row's physical coefficients. */
  mechanicEnvironmentKey(scope: MechanicScope, entry?: MechanicEntry): string {
    const {project: pid, factory: id, kind} = scope;
    const project = this.document?.projects.find(p => p.id === pid);
    const universe = kind === 'universe';
    const factory = universe ? project?.universes?.find(f => f.id === id) : project?.factories.find(f => f.id === id);
    if (!project || !factory) return '';
    const cargo = universe && (!entry || isCargoKind(entry.mechanic.type));
    const key = (universe ? cargo ? 'cargo:' : 'local:' : 'factory:') + id;
    let settings = this.flowSettings.get(project);
    if (!settings) {
      settings = new Map();
      this.flowSettings.set(project, settings);
    }
    // A legacy save can inherit a higher ceiling from equipment in a sibling.
    const grade = (universe ? this.implicitUniverseQuality : this.implicitFactoryQuality)?.get(pid + ':' + id);
    const game = project.context_id ?? this.activeContextId;
    const stamp = JSON.stringify([this.workspace, this.flowRevision, this.contextGenerations.get(pid), game, grade]);
    const cached = settings.get(key);
    if (cached?.stamp === stamp) return cached.value;
    // Serialize and retain a large milestone list once per scope and environment.
    const actual = effectiveProject(project, factory.overrides);
    const next = JSON.stringify([stamp, mechanicFlowSettings(actual.settings),
      actual.planning?.ignore_surface_conditions ?? false,
      'settings' in factory ? factory.settings : null,
      cargo ? actual.settings.orbital_transport_costs : null]);
    // Scalar edits replace the project shell. Reuse an equal string once
    // per scope so a long milestone list isn't compared for every row.
    const slot = pid + ':' + key;
    const old = this.lastEnvironments.get(slot);
    const value = old === next ? old : next;
    if (old === undefined && this.lastEnvironments.size >= 64) this.lastEnvironments.clear();
    this.lastEnvironments.set(slot, value);
    settings.set(key, {stamp, value});
    return value;
  }

  private positionedRow(scope: MechanicScope, id: MechanicId) {
    const rows = this.mechanicDestination(scope)?.document.mechanics;
    if (!rows) return;
    let positions = this.flowPositions.get(rows);
    if (!positions) {
      positions = new Map();
      for (const [i, row] of rows.entries()) positions.set(row.id, i);
      this.flowPositions.set(rows, positions);
    }
    const index = positions.get(id);
    if (index != null) return {index, row: rows[index]};
  }

  previewRequest(scope: MechanicScope) {
    const { project } = scope;
    return {
      session:this.session, project, scope:scopeTarget(scope), revision:this.publishedRevision,
      context_generation:this.contextGenerations.get(project) ?? null,
    };
  }

  loadMechanicPreview(scope: MechanicScope, entry: MechanicEntry): Promise<RowPreview> {
    const current = this.positionedRow(scope, entry.id);
    if (!current) return Promise.reject(Error('机制不存在'));
    const {index, row} = current;
    // The location is a row component even for a local device. A change
    // of site invalidates a cached preview, a mere enable toggle does not.
    const identity = (v: MechanicEntry) => JSON.stringify([v.location, v.mechanic]);
    const hash = identity(row);
    if (row !== entry && identity(entry) !== hash) return Promise.reject(Error('机制配置已改变'));
    const key = JSON.stringify([scope.kind, scope.project, scope.factory, entry.id]);
    const environment = this.mechanicEnvironmentKey(scope, entry);
    const request = this.previewRequest(scope);
    const pages = this.pages;
    return this.rowPreviews.get(key, hash, async () => {
      const value = await pages.get(request, index, entry.id);
      if (this.mechanicEnvironmentKey(scope, entry) !== environment) throw Error('机制环境已改变');
      const now = this.positionedRow(scope, entry.id)?.row;
      if (now !== row && (!now || identity(now) !== hash)) throw Error('机制配置已改变');
      return value;
    }, request.revision, environment);
  }

  loadSolarBalance(scope: MechanicScope, entry: MechanicEntry) {
    return this.loadMechanicPreview(scope, entry).then(preview => preview.solar);
  }

  // Sources also depend on locations of targets, expressions, external inputs,
  // budget metrics and disabled rows. Let Rust resolve the complete set.
  universeSourceKey(project: number, universe: number) {
    const scope = {project, factory: universe, kind: 'universe'} as const;
    return JSON.stringify([project, universe, this.analysisVersion(scope)?.key]) + this.mechanicEnvironmentKey(scope);
  }

  loadUniverseSources(project: number, universe: number) {
    const signature = this.universeSourceKey(project, universe);
    const request = this.previewRequest({project, factory: universe, kind: 'universe'});
    return this.sourceLists.get(JSON.stringify([project, universe]), signature, async () => {
      const values = await universeSources(request);
      if (this.universeSourceKey(project, universe) !== signature) throw Error('宇宙来源已改变');
      return checkedSources(values);
    }, request.revision);
  }

  clearMechanicFlowCache(): void {
    this.flowRevision++;
    this.pages = new MechanicFlowPages(mechanicPreviewBatch);
    this.lastEnvironments.clear();
    this.rowPreviews.clear();
    this.sourceLists.clear();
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
    this.catalogLoad = undefined;
    this.catalogIndex = null;
    this.clearCatalogDetails();
  }

  private clearCatalogDetails(): void {
    this.catalogNames.clear();
    this.details.clear();
    this.detailGeneration++;
    this.editing.clear();
  }

  // ── 项目 / 工厂 ─────────────────────────────────────────────────

  newProject(name: string): Promise<void> {
    return this.createAndSelect({ scope: "application", action: { "new-project": { name } } });
  }

  /** 关闭项目：decision = "discard"（不保存关闭）| "save"（先保存再关闭）。 */
  async closeProject(decision: "discard" | "save" = "discard", expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    await this.send({
      scope: "application",
      action: { "close-project": { project, decision } },
    }, expected ?? this.captureEdit(project));
  }

  /** 只有已绑定且允许自动写回的项目才有保存位置。 */
  projectSavePath(project: ProjectId): string | null {
    return this.projectPaths.get(project) ?? null;
  }

  projectUnsaved(project: ProjectId): boolean {
    return this.dirtyProjects.has(project);
  }

  async addFactory(name: string, expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    return this.createAndSelect({
      scope: "project",
      action: { project, action: { "add-factory": { name, template: "empty" } } },
    }, expected);
  }

  async addUniverse(name: string, expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    return this.createAndSelect({
      scope: "project",
      action: { project, action: { "add-universe": { name } } },
    }, expected);
  }

  cloneFactory({ project, factory, kind }: MechanicScope, expected?: EditGuard): Promise<void> {
    const action: ProjectAction = kind === "universe"
      ? { "clone-universe": { universe: factory } }
      : { "clone-factory": { factory } };
    return this.createAndSelect({ scope: "project", action: { project, action } }, expected);
  }

  private async createAndSelect(
    message: Extract<AppMessage, { scope: "application" | "project" }>, expected?: EditGuard,
  ): Promise<void> {
    // A local tab switch (including A → B → A) need not publish a new document.
    const owner = this.settingsOwner;
    const base = this.publishedRevision;
    const result = await this.send(message, expected);
    if (owner !== this.settingsOwner || !this.isCurrentStep(base, result)) return;
    if (message.scope === "application") {
      const id = result.created.projects[0];
      if (this.document?.projects.some(p => p.id === id)) await this.selectProject(id);
      return;
    }
    const { project, action } = message.action;
    if (project !== owner.project) return;
    if ("add-factory" in action || "clone-factory" in action) {
      const id = result.created.factories[0];
      if (this.selectedProject?.factories.some(f => f.id === id)) await this.selectFactory(id);
      return;
    }
    // Only a populated clone needs an immediate solve.
    this.openUniverse(result.created.universes[0], "clone-universe" in action);
  }

  async removeUniverse(universe: UniverseId, expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    await this.send({
      scope: "project",
      action: { project, action: { "remove-universe": { universe } } },
    }, expected);
  }

  async selectUniverse(universe: UniverseId | null): Promise<void> {
    if (universe != null) this.openUniverse(universe, true);
    else if (this.selectedUniverseId != null) await this.selectFactory(this.previousFactoryId);
  }

  private openUniverse(universe: UniverseId, solveIfMissing: boolean): void {
    if (!this.selectedProject?.universes.some(u => u.id === universe)) return;
    const previous = this.selectedUniverseId;
    if (previous == null) this.previousFactoryId = this.selectedFactoryId;
    this.clearUniverseSolve();
    this.selectedUniverseId = universe;
    this.selectedFactoryId = this.selectedMechanic = null;
    if (previous !== universe) this.selectionChanged();
    this.universeSolve = this.universeSolveCache.get(`${this.selectedProjectId}:${universe}`) ?? null;
    if (solveIfMissing && !this.universeSolve) void this.solveSelectedUniverse();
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
      this.universeOperationVersion++;
      this.universeSolve = result;
      this.universeSolveError = this.universeSolveDiagnostic = null;
      this.universeSolving = false;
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
      } else if (this.refreshTask) {
        // A newer event may be waiting for its document. Do not use its
        // unverified revision as a watermark for this direct read.
        await this.refreshTask;
      }
      if (!current()) return;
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
  }

  /** 重命名项目。 */
  async setProjectName(name: string, expected?: EditGuard): Promise<void> {
    const project = expected?.project ?? this.requireProject();
    await this.send({ scope: "project", action: { project, action: { "set-name": { name } } } }, expected);
  }

  /** 重命名工厂。 */
  async setFactoryName(name: string, scope: MechanicScope, expected?: EditGuard): Promise<void> {
    await this.send(scopeMessage(scope, { "set-name": { name } }), expected);
  }

  async selectProject(project: ProjectId | null): Promise<void> {
    const previousCatalog = this.catalogSource();
    if (!this.pruneSelection(project)) return;
    this.updateCatalog(previousCatalog);
    this.clearUniverseSolve();
    this.selectionChanged(true);
    this.restoreSolveForSelection();
    this.refreshImplicitSources().catch(() => {});
  }

  private clearUniverseSolve(): void {
    this.universeSolveGeneration++;
    this.universeSolving = false;
    this.universeSolve = null;
    this.universeSolveError = this.universeSolveDiagnostic = null;
  }

  async selectFactory(factory: FactoryId | null): Promise<void> {
    const factories = this.selectedProject?.factories ?? [];
    const next = factories.find((entry) => entry.id === factory) ?? factories[0];
    const changed = this.selectedFactoryId !== (next?.id ?? null);
    if (!changed && this.selectedUniverseId == null) return;
    if (this.selectedUniverseId != null) this.clearUniverseSolve();
    this.previousFactoryId = null;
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
    return this.factoryRequests.has(this.selectedPlanKey);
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
      if (this.isSolvingCurrent) return;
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
    this.universeOperationVersion++;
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

  /** A production shortcut follows an existing override even in project mode.
   * Otherwise, both shortcuts and the settings editor use the selected owner. */
  shortcutTarget(field: SettingKey) {
    return this.selectedScope?.overrides?.some(o => o.field === field)
      ? this.selectedTarget : this.settingsOwner.target;
  }

  setSetting(action: SettingAction, expected = this.captureEdit(this.requireProject()),
             target = this.settingsOwner.target): Promise<DispatchResult> {
    const project = expected.project;
    return this.send({ scope: "settings", action: { project, target, action } }, expected);
  }

  async changeInheritance(fields: SettingKey[], inherit: boolean, expected: EditGuard, owner: typeof this.settingsOwner) {
    const { target, project } = this.settingsOwner;
    if (!target || owner !== this.settingsOwner || project !== expected.project) throw Error("工厂已切换，请重新选择设置。");
    const action = inherit ? { "inherit-settings": { fields } } : { "localize-settings": { fields } };
    return this.send({ scope: "edit", action: { project, target, action } }, expected);
  }

  private async sendSetting(action: SettingAction, expected?: EditGuard): Promise<void> {
    await this.setSetting(action, expected);
  }

  setValue(value: DirectSetting, expected?: EditGuard): Promise<DispatchResult> {
    return this.setSetting({ "set-value": value }, expected);
  }

  async setShortcut(value: DirectSetting): Promise<void> {
    await this.setSetting({ "set-value": value }, undefined, this.shortcutTarget(value.field));
  }

  setTimeScale(value: TimeScale): Promise<void> {
    return this.setShortcut({ field: "time_scale", value });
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

  setFactoryContext(factory: FactoryId, context: FactoryContextAction, expected: EditGuard): Promise<DispatchResult> {
    return this.send({
      scope: "factory",
      action: { project: expected.project, factory, action: { context } },
    }, expected);
  }

  setStrictSource(strict: boolean, scope: MechanicScope): Promise<DispatchResult> {
    return this.send(scopeMessage(scope, { "set-strict-source": { strict } }));
  }

  setStrictSink(strict: boolean, scope: MechanicScope): Promise<DispatchResult> {
    return this.send(scopeMessage(scope, { "set-strict-sink": { strict } }));
  }

  // ── 目标 ────────────────────────────────────────────────────────

  async addTarget(itemId: string, amount: number): Promise<void> {
    return this.addTargetFlow({ Item: { id: itemId, quality: "normal" } }, amount);
  }

  async addTargetFlow(flow: DualVar, amount: number): Promise<void> {
    await this.send(tableMessage(this.requireFactory(), at => ({ target: { add: { flow: at(flow), amount } } })));
  }

  async addExternalInputFlow(
    flow: DualVar, penalty: number, scope: MechanicScope = this.requireFactory(),
    expected?: EditGuard, location?: Location,
  ): Promise<DispatchResult> {
    return this.send(tableMessage(scope, at => ({
      "external-input": { add: { flow: at(flow, location), penalty } },
    })), expected);
  }

  async removeExternalInput(input: ExternalInputId, scope: MechanicScope = this.requireFactory()): Promise<void> {
    await this.send(tableMessage(scope, { "external-input": { remove: { input } } }), this.captureEdit(scope.project));
  }

  /** 更改已有外部输入的流（不改变惩罚系数）。 */
  async setExternalInputFlow(
    input: ExternalInputId, flow: DualVar, scope: MechanicScope = this.requireFactory(),
    expected?: EditGuard, location?: Location,
  ): Promise<DispatchResult> {
    return this.send(tableMessage(scope, at => ({
      "external-input": { "set-flow": { input, flow: at(flow, location) } },
    })), expected);
  }

  async reorderExternalInputs(
    order: ExternalInputId[], scope: MechanicScope = this.requireFactory(), expected = this.captureEdit(scope.project),
  ): Promise<void> {
    await reorderIds(order,
      () => this.mechanicDestination(scope)?.document.external_inputs ?? [],
      (input, position) => this.send(tableMessage(scope, {
        "external-input": { reorder: { input, position } },
      }), expected),
      inputs => this.send(tableMessage(scope, {
        "external-input": { "set-order": { inputs } },
      }), expected));
  }

  async setExternalInputPenalty(
    input: ExternalInputId, penalty: number, scope: MechanicScope = this.requireFactory(), expected?: EditGuard,
  ): Promise<DispatchResult> {
    return this.send(tableMessage(scope, { "external-input": { "set-penalty": { input, penalty } } }), expected);
  }

  universeSolving = $state(false);
  private universeOperationVersion = 0;

  readonly planets = $derived(planetChoices(this.catalogIndex));
  // A local choice can override this default only for this universe and
  // catalog binding. Ordinary row publications must leave the choice alone.
  private locations = $derived.by(() => {
    void this.workspace;
    void this.selectedProjectId;
    void this.selectedUniverseId;
    void this.detailGeneration;
    return initialLocations(this.planets);
  });
  get universeLocations() { return this.locations; }
  get universeAddLocation() { return this.locations.entries; }
  selectUniverseLocation(change: LocationChange) {
    this.locations = chooseLocation(this.locations, change);
  }
  ensureUniverseLocationVisible(location?: Location) {
    if (this.locations.filter && locationKey(this.locations.filter) !== locationKey(location)) {
      this.selectUniverseLocation({ filter: null });
    }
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
  async dispatchUniverse(project: ProjectId, universe: UniverseId, action: UniverseAction, expected?: EditGuard) {
    // Only a new solve or a published change of the selected scope's inputs
    // supersedes its in-flight solve. Reorders and rejected edits may produce
    // no result of their own, and this write can even target another tab.
    const sites = project === this.selectedProjectId && universe === this.selectedUniverseId ? this.locations : null;
    const base = this.publishedRevision;
    const result = await this.send({scope:'universe', action:{project, universe, action}}, expected);
    // A recommendation refers to the target's site, even when a different
    // site is selected. Only reveal the row created by this exact receipt.
    const id = result.created.mechanics[0];
    if (id != null && sites?.filter && sites === this.locations && this.isCurrentStep(base, result)) {
      const row = this.selectedUniverse?.mechanics.find(entry => entry.id === id);
      if (row) this.ensureUniverseLocationVisible(row.location);
    }
    return result;
  }
  /** Scope captured once; a universe projection never becomes the selected factory. */
  mechanicCommands(scope: MechanicScope = this.requireFactory(), expected?: EditGuard): MechanicCommands {
    return new MechanicCommands({
      getFactory: scope => this.mechanicDestination(scope)?.document ?? null,
      universeAddLocation: () => this.universeAddLocation,
      send: message => message.scope === "universe"
        ? this.dispatchUniverse(message.action.project, message.action.universe, message.action.action, expected)
        : this.send(message, expected),
    }, scope);
  }

  // ── 自动规划偏好（项目默认或本厂覆盖） ───────────────────────────

  private planningMessage(action: PlanningAction): Promise<void> {
    return this.sendSetting({ planning: action });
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
   * 一次设置编辑替换所选范围内的列表。后端根据该范围的可达性筛选并统一提交。
   * 调用方需明确指定品质，解锁某个品质不代表已经能量产相应插件。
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
    return this.requestSolve(this.requireFactory(), "recompute");
  }

  async autoPlan(owner: MechanicScope): Promise<void> {
    const key = planKey(owner.project, owner.factory, owner.kind === "universe" ? owner.factory : null);
    if (this.localPlans.has(key)) return;
    const ticket = Symbol();
    this.localPlans.set(key, ticket);
    try {
      await this.requestSolve(owner, "auto-plan");
    } finally {
      // Reopening an identically numbered scope must not clear its new run.
      if (this.localPlans.get(key) === ticket) this.localPlans.delete(key);
    }
  }

  private async requestSolve(owner: MechanicScope, solve: SolveAction): Promise<void> {
    const { project, factory, kind } = owner;
    const game = this.contextGenerations.get(project);
    const version = this.analysisVersion(owner);
    const universe = kind === "universe";
    const key = planKey(project, factory);
    const request = { project, notified: false };
    if (universe) {
      this.universeOperationVersion++;
      this.universeSolveGeneration++;
      this.universeSolving = false;
      this.universeSolveError = this.universeSolveDiagnostic = null;
    } else {
      this.factoryRequests.set(key, request);
    }
    const operation = this.universeOperationVersion;
    try {
      const expected = solve === "auto-plan" ? this.captureEdit(project) : undefined;
      await this.send(scopeMessage(owner, { solve }), expected);
    } catch (error) {
      // An unstamped rejection belongs only to the exact inputs we sent.
      // Planning can commit before verification fails. Refresh regardless,
      // then let the stamped event describe any failure on the new inputs.
      await this.refresh().catch(() => {});
      const current = this.selectedProjectId === project && game === this.contextGenerations.get(project)
        && version != null && version === this.analysisVersion(owner);
      if (universe) {
        if (operation === this.universeOperationVersion && current && this.selectedUniverseId === factory) {
          this.universeSolveDiagnostic = diagnosticFrom(error);
          this.universeSolveError = this.universeSolveDiagnostic.message;
        }
      } else if (this.factoryRequests.get(key) === request && !request.notified) {
        if (current && this.selectedFactoryId === factory && this.selectedUniverseId == null) {
          this.solveDiagnostic = diagnosticFrom(error);
          this.solveError = this.solveDiagnostic.message;
        }
      }
      throw error;
    } finally {
      if (!universe && this.factoryRequests.get(key) === request) this.factoryRequests.delete(key);
    }
  }

  // ── 派生访问 ────────────────────────────────────────────────────

  /** The editable project defaults never contain a factory's local values. */
  get projectDefaults() {
    return (
      this.document?.projects.find((project) => project.id === this.selectedProjectId) ?? null
    );
  }

  projectFor(owner: MechanicScope) {
    const defaults = this.document?.projects.find(p => p.id === owner.project);
    if (!defaults) return null;
    const scope = scopeDocument(defaults, scopeTarget(owner));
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
    return this.selectedProject?.context_id ?? this.activeContextId ?? "";
  }

  /** 补全有效选择，返回所属项目是否改变。工厂 ID 只在同一项目内有意义。 */
  private pruneSelection(requested = this.selectedProjectId): boolean {
    const projects = this.document?.projects ?? [];
    const project = projects.find((entry) => entry.id === requested) ?? projects[0];
    const projectId = project?.id ?? null;
    const changed = projectId !== this.selectedProjectId;
    if (changed) {
      this.previousFactoryId = this.selectedFactoryId = null;
      this.selectedUniverseId = null;
    }
    const factories = project?.factories ?? [];
    const universes = project?.universes ?? [];
    const universeSelected = universes.some((entry) => entry.id === this.selectedUniverseId);
    const lostUniverse = !universeSelected && this.selectedUniverseId != null;
    const requestedFactory = lostUniverse ? this.previousFactoryId : this.selectedFactoryId;
    const factory = universeSelected
      ? null
      : factories.find((entry) => entry.id === requestedFactory) ?? factories[0];
    const factoryId = factory?.id ?? null;
    if (changed || lostUniverse || factoryId !== this.selectedFactoryId) {
      this.selectedMechanic = null;
    }
    this.selectedProjectId = projectId;
    this.selectedFactoryId = factoryId;
    if (!universeSelected) {
      this.previousFactoryId = this.selectedUniverseId = null;
    } else if (!factories.some(f => f.id === this.previousFactoryId)) {
      this.previousFactoryId = null;
    }
    return changed;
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
