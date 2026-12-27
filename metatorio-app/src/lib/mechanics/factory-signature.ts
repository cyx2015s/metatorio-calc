import type { AppDocument } from '../runtime/types';
import { effectiveProject } from '../runtime/project-settings.ts';

const ordered = <T extends { id: number }>(items: T[]) => [...items].sort((a, b) => a.id - b.id);

/** Only numerical inputs invalidate a cached solve; names/order/display units do not. */
export function factorySolveSignatures(document: AppDocument | null): Map<string, string> {
  const signatures = new Map<string, string>();
  for (const defaults of document?.projects ?? []) {
    for (const factory of defaults.factories) {
      const { name, id, mechanics, targets, external_inputs, target_expressions, overrides, inspection_settings, ...environment } = factory;
      const project = effectiveProject(defaults, overrides);
      const { time_scale, ...settings } = project.settings;
      signatures.set(`${project.id}:${id}`, JSON.stringify([project.context_id, project.planning?.ignore_surface_conditions ?? false, settings, environment, {
        mechanics: ordered(mechanics), targets: ordered(targets), external_inputs: ordered(external_inputs),
        expressions: ordered(target_expressions).map(expression => ({ ...expression, terms: ordered(expression.terms) })),
      }]));
    }
  }
  return signatures;
}

export function factoryImplicitSignature(document: AppDocument | null, projectId: number | null, factoryId: number | null): string {
  const defaults = document?.projects.find(entry => entry.id === projectId);
  const factory = defaults?.factories.find(entry => entry.id === factoryId);
  const project = defaults && effectiveProject(defaults, factory?.overrides);
  const { time_scale, ...settings } = project?.settings ?? {};
  return JSON.stringify([projectId, factoryId, project?.context_id, project?.planning?.ignore_surface_conditions ?? false, settings, factory?.settings,
    factory?.external_inputs.map(input => JSON.stringify(input.flow)).sort()]);
}
