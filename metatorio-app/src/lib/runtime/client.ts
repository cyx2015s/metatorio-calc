// Rust 侧拥有线协议契约；这里只保留浏览器环境守卫和界面参数顺序适配。
import { commands as generatedCommands, events } from "./bindings.ts";
import type {
  AutoPlanProgressNotification_Serialize, SolveErrorEvent_Serialize, SolveResultEvent_Serialize,
  UniverseSolveErrorEvent_Serialize, UniverseSolveResultEvent_Serialize,
} from "./bindings";
import type { ContextList, DualVar, RuntimeDiagnostic } from "./types";
export type { ProjectFileOpen, ExportInfo as NetworkPngExport } from "./bindings.ts";

const commands = new Proxy(generatedCommands, {
  get(target, key, receiver) {
    const command = Reflect.get(target, key, receiver);
    if (typeof command !== "function") return command;
    return (...args: unknown[]) => {
      if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
        return Promise.reject(new Error("不在 Tauri 环境中：请用 `pnpm tauri dev` 启动（纯浏览器没有 invoke）。"));
      }
      return Reflect.apply(command, undefined, args);
    };
  },
});

export const dispatch = commands.dispatch;
export const syncDocument = commands.syncDocument;
export const universeSources = commands.universeSources;
export const machineReview = commands.machineReview;
export const effectiveQualityLimit = commands.effectiveQualityLimit;
export const getBlueprintLogisticsCatalog = commands.getBlueprintLogisticsCatalog;
export const analyzeFactory = commands.analyzeFactory;
export const recipeQuoteWindow = commands.recipeQuoteWindow;
export const workspaceMounted = commands.workspaceMounted;
export const gameCapabilities = commands.gameCapabilities;
export const openGameDocument = commands.openGameDocument;
export const queryGameDocument = commands.queryGameDocument;
export const editGameDocument = commands.editGameDocument;
export const saveGameDocument = commands.saveGameDocument;
export const closeGameDocument = commands.closeGameDocument;
export const editorFacts = commands.editorFacts;
export const activityLoaders = commands.activityLoaders;
export const configureActivity = commands.configureActivity;
export const evaluateActivityCatalog = commands.evaluateActivityCatalog;
export const inspectActivityProject = commands.inspectActivityProject;
export const prepareActivityFile = commands.prepareActivityFile;
export const parseExchangePorts = commands.parseExchangePorts;
export const analyzeExchange = commands.analyzeExchange;
export const parseLinearIndicator = commands.parseLinearIndicator;
export const cancelAnalysis = commands.cancelAnalysis;
export const applyFrontier = commands.applyFrontier;
export const onAnalysisProgress = (handler: (progress: import("./bindings").AnalysisProgress) => void) =>
  events.analysisProgress.listen(event => handler(event.payload));
export const analyzeFactoryClusters = commands.analyzeFactoryClusters;
export const generateFactoryBlueprint = (
  project: number,
  factory: number,
  options: import("./types").BlueprintGenerateOptions | null = null,
) => commands.generateFactoryBlueprint(project, factory, options);

export const solveUniverse = commands.solveUniverse;
export const beginNetworkPng = commands.beginNetworkPng;
export const finishNetworkPng = commands.finishNetworkPng;
export const abortNetworkPng = commands.abortNetworkPng;
export const accessibility = commands.accessibility;
export const milestonesOrdered = commands.milestonesOrdered;
export const productivity = commands.productivity;
export const loadBundledDump = commands.loadBundledDump;
export const loadDump = commands.loadDump;
export const installProfile = commands.installProfile;
export const previewProfile = commands.previewProfile;
export const profileRules = commands.profileRules;
export const listContexts = commands.listContexts;
export const pickGameExecutable = commands.pickGameExecutable;
export const pickDumpFile = commands.pickDumpFile;
export const pickModDir = commands.pickModDir;
export const catalogIndex = commands.catalogIndex;
export const implicitSources = commands.implicitSources;
export const mechanicPreviewBatch = commands.mechanicPreviewBatch;
export const openProjectFile = commands.openProjectFile;
export const takeProjectOpenRequests = commands.takeProjectOpenRequests;
export const pickProjectFile = commands.pickProjectFile;
export const pickProjectSavePath = commands.pickProjectSavePath;
export const projectSavePath = commands.projectSavePath;
export const loadIcon = commands.icon;

// 适配器保留现有界面的参数顺序与可选 mod 目录参数。
export const loadGameContext = (executablePath: string, modDir?: string | null) => commands.loadGameContext(executablePath, modDir ?? null);
export const prototypeDetail = (contextId: string, kind: string, name: string, provider: string) => commands.prototypeDetail(contextId, kind, name, provider);
export const suggest = (flow: DualVar, contextId: string, provider: string) => commands.suggest(contextId, flow, provider);
export const mechanicOptions = commands.mechanicOptions;
export const previewLocalEdit = commands.previewLocalEdit;

export async function writeNetworkPngTile(exportId: number, x: number, y: number, png: Blob): Promise<void> {
  const imageBase64 = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve((reader.result as string).split(",")[1]);
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(png);
  });
  await commands.writeNetworkPngTile(exportId, x, y, imageBase64);
}

export const onProjectOpenRequested = (handler: () => void) => events.projectOpenRequested.listen(handler);
export const onAutoPlanProgress = (handler: (progress: AutoPlanProgressNotification_Serialize) => void) => events.autoPlanProgress.listen(event => handler(event.payload));
export const onSolveResult = (handler: (result: SolveResultEvent_Serialize) => void) => events.solveResult.listen(event => handler(event.payload));
export const onSolveError = (handler: (message: SolveErrorEvent_Serialize) => void) => events.solveError.listen(event => handler(event.payload));
export const onContextsChanged = (handler: (list: ContextList) => void) => events.contextsChanged.listen(event => handler(event.payload));
export const onContextError = (handler: (message: string) => void) => events.contextError.listen(event => handler(event.payload));
export const onDocumentChanged = (handler: (revision: number | null) => void) => events.documentChanged.listen(event => handler(event.payload));
export const onCommandError = (handler: (errors: (string | RuntimeDiagnostic)[]) => void) => events.commandError.listen(event => handler(event.payload));
export const onUniverseSolveResult = (handler: (result: UniverseSolveResultEvent_Serialize) => void) => events.universeSolveResult.listen(event => handler(event.payload));
export const onUniverseSolveError = (handler: (error: UniverseSolveErrorEvent_Serialize) => void) => events.universeSolveError.listen(event => handler(event.payload));
