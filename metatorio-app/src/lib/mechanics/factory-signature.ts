import type { AppDocument } from '../runtime/types';
import { effectiveProject } from '../runtime/project-settings.ts';

export function factoryImplicitSignature(document: AppDocument | null, projectId: number | null, factoryId: number | null): string {
  const defaults = document?.projects.find(entry => entry.id === projectId);
  const factory = defaults?.factories.find(entry => entry.id === factoryId);
  const project = defaults && effectiveProject(defaults, factory?.overrides);
  const { time_scale, ...settings } = project?.settings ?? {};
  return JSON.stringify([projectId, factoryId, project?.context_id, project?.planning?.ignore_surface_conditions ?? false, settings, factory?.settings,
    factory?.external_inputs.map(input => JSON.stringify(input.flow)).sort()]);
}
