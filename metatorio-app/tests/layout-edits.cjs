// Only the small edits exercised by the shared layout fixture live here.
// Scenarios testing conflicts, history or validation use their own host.
function installLayoutEdits(host = globalThis) {
  let revision = 0;
  let nextId = 1;
  const versions = new WeakMap();
  const dirty = new Set();
  const history = {workspace:{undo:null, redo:null}, projects:[]};
  function publishChange(project, affected = []) {
    revision++;
    dirty.add(project.id);
    for (const owner of affected) versions.set(owner, revision);
  }
  // IPC object keys may arrive in a different order from the seed JSON.
  function same(a, b) {
    if (a === b) return true;
    if (!a || !b || typeof a !== 'object' || typeof b !== 'object' || Array.isArray(a) !== Array.isArray(b)) return false;
    const keys = Object.keys(a);
    return keys.length === Object.keys(b).length && keys.every(k => Object.hasOwn(b, k) && same(a[k], b[k]));
  }
  function set(row, key, value) {
    if (same(row[key], value)) return false;
    row[key] = value;
    return true;
  }
  function find(rows, id) {
    const row = rows?.find(row => row.id === id);
    if (!row) throw Error('Unknown fixture row ' + id);
    return row;
  }
  function editMechanic(rows, {mechanic, action}) {
    const row = find(rows, mechanic).mechanic;
    if ('set-fuel' in action) return set(row, 'fuel', action['set-fuel']);
    if ('set-launch' in action) return set(row, 'launch', action['set-launch']);
    if ('set-neighbours' in action) return set(row, 'neighbours', action['set-neighbours']);
    const pick = action.select;
    if (['accumulator', 'recipe', 'machine', 'fluid', 'item'].includes(pick?.role) && pick.role in row) {
      return set(row, pick.role, pick.value);
    }
    if (action.inherit === 'fluid' && 'fluid' in row) return set(row, 'fluid', '');
    const t = action['set-temperature'];
    if (t && 'fuel' in t) return set(row.fuel, 'temperature', t.fuel);
    for (const key of ['input', 'output', 'heat']) {
      if (t && key in t) return set(row, key, t[key]);
    }
    const slot = action.module?.['set-module-slot'];
    if (slot?.module && row.modules.modules[slot.slot]) return set(row.modules.modules, slot.slot, slot.module);
    const module = action.module?.['set-beacon-module-count'];
    if (module) return set(row.modules.beacons[module.beacon].modules[module.module], 1, module.count);
    const remove = action.module?.['remove-beacon-module'];
    if (remove) {
      const modules = row.modules.beacons[remove.beacon].modules;
      if (!modules[remove.module]) throw Error('Unknown beacon module');
      modules.splice(remove.module, 1);
      return true;
    }
  }
  function move(rows, id, position) {
    const index = rows.indexOf(find(rows, id));
    if (!Number.isInteger(position) || position < 0 || position >= rows.length) throw Error('Invalid row position');
    if (index === position) return false;
    rows.splice(position, 0, ...rows.splice(index, 1));
    return true;
  }
  function reorder(rows, ids) {
    const byId = new Map(rows.map(row => [row.id, row]));
    if (ids.length !== rows.length || new Set(ids).size !== ids.length || ids.some(id => !byId.has(id))) {
      throw Error('Expected a permutation of all row IDs');
    }
    if (ids.every((id, i) => rows[i].id === id)) return false;
    rows.splice(0, rows.length, ...ids.map(id => byId.get(id)));
    return true;
  }
  function editList(rows, list) {
    const enabled = list['set-enabled'];
    if (enabled) return set(find(rows, enabled.mechanic), 'enabled', enabled.enabled);
    if (list.reorder) return move(rows, list.reorder.mechanic, list.reorder.position);
    if (list['set-order']) return reorder(rows, list['set-order'].mechanics);
  }
  function editTable(owner, action, created) {
    const rows = owner.external_inputs;
    const input = action['external-input'];
    const target = action.target;
    // Document rows omit optional coordinates, while commands include null.
    function setFlow(row, {flow, location, dimensions}) {
      if (flow == null || location === undefined) throw Error('Incomplete resource');
      const assign = (key, value) => value == null ? Object.hasOwn(row,key) && delete row[key] : set(row,key,value);
      const moved = assign('location', location);
      const resized = assign('dimensions', dimensions);
      return set(row, 'flow', flow) || moved || resized;
    }
    function insert(key, {resource, ...entry}) {
      const list = owner[key];
      const id = entry.id ?? Math.max(nextId, ...list.map(row => row.id + 1));
      if (list.some(row => row.id === id)) throw Error('Repeated layout id ' + id);
      nextId = Math.max(nextId, id + 1);
      (created[key] ??= []).push(id);
      const row = {...entry, id};
      setFlow(row, resource);
      list.push(row);
      return true;
    }
    if (target?.add) return insert('targets', target.add);
    if (target?.reorder) return move(owner.targets, target.reorder.target, target.reorder.position);
    if (input?.reorder) return move(rows, input.reorder.input, input.reorder.position);
    if (input?.['set-order']) return reorder(rows, input['set-order'].inputs);
    if (target?.['set-amount']) {
      const {target:id, amount} = target['set-amount'];
      return set(find(owner.targets, id), 'amount', amount);
    }
    if (target?.['set-flow']) {
      const {target:id, resource} = target['set-flow'];
      return setFlow(find(owner.targets, id), resource);
    }
    // Selector/layout probes need simple inserts. Price identity, conflicts,
    // batch operations and history are exercised by the Rust edit session.
    if (input?.add) return insert('external_inputs', input.add);
    if (input?.['set-penalty']) {
      const {input:id, penalty} = input['set-penalty'];
      return set(find(rows, id), 'penalty', penalty);
    }
    if (input?.['set-flow']) {
      const {input:id, resource} = input['set-flow'];
      return setFlow(find(rows, id), resource);
    }
    if (input?.remove) {
      rows.splice(rows.indexOf(find(rows, input.remove.input)), 1);
      return true;
    }
  }
  function dispatch({message, expected}, template) {
    // IPC sends values. A later draft must never mutate a committed row.
    const {scope, action:address} = JSON.parse(JSON.stringify(message));
    const projects = host.__layoutDocument.projects;
    const created = {};
    const publish = (project, changed, affected = []) => {
      if (typeof changed !== 'boolean') {
        const error = Error('Unhandled fixture dispatch ' + JSON.stringify(message));
        host.reportError?.(error); // UI error banners can otherwise swallow fixture mistakes.
        throw error;
      }
      if (changed) publishChange(project, affected);
      return {revision, changed, created, commands:[], history};
    };
    if (scope === 'application' && address?.['new-project']) {
      const id = Math.max(0, ...projects.map(p => p.id)) + 10;
      const project = structuredClone(template);
      project.id = id;
      project.name = address['new-project'].name;
      project.scopes = [{...project.scopes[0], id:id+1, mechanics:[], targets:[], external_inputs:[], target_expressions:[]}];
      projects.push(project);
      created.projects = [id];
      created.scopes = project.scopes.map(table => table.id);
      return publish(project, true, project.scopes);
    }
    if (scope === 'history' || !address?.action) return publish();
    const project = find(projects, address.project);
    if (expected?.project !== project.id || expected.session !== host.__catalogFrame().session ||
        !Number.isSafeInteger(expected.revision) || !Number.isSafeInteger(expected.context_generation)) {
      throw Error('Expected the original project guard for ' + JSON.stringify(message));
    }
    const {action, target} = address;
    if (scope === 'project' && action['set-name']) {
      return publish(project, set(project, 'name', action['set-name'].name));
    }
    if (scope === 'settings' && target === null) {
      const all = project.scopes;
      const value = action['set-value'];
      if (value && ['time_scale', 'mining_productivity'].includes(value.field)) {
        return publish(project, set(project.settings, value.field, value.value),
          value.field === 'time_scale' ? [] : all);
      }
      const unlock = action['set-milestone-unlocked'];
      if (unlock) {
        const row = project.settings.milestones.find(m => same(m.node, unlock.node));
        return publish(project, set(row, 'unlocked', unlock.unlocked), all);
      }
    }
    if (scope === 'edit') {
      const owner = findScope(project, target);
      if (!owner) throw Error('Missing fixture scope ' + JSON.stringify(target));
      const input = action['external-input'];
      if (input || action.target) {
        const orderOnly = action.target?.reorder || input?.reorder || input?.['set-order'];
        return publish(project, editTable(owner, action, created), orderOnly ? [] : [owner]);
      }
      if (action['set-name']) return publish(project, set(owner, 'name', action['set-name'].name));
      if (action['mechanic-list']) {
        const list = action['mechanic-list'];
        return publish(project, editList(owner.mechanics, list), list['set-enabled'] ? [owner] : []);
      }
      if (action.mechanic) return publish(project, editMechanic(owner.mechanics, action.mechanic), [owner]);
      if (action.solve === 'auto-plan' && host.__layoutEdits.plan) {
        return publish(project, host.__layoutEdits.plan(owner), [owner]);
      }
    }
    return publish(project);
  }
  function findScope(project, target) {
    return project?.scopes.find(table => table.id === target);
  }
  host.__layoutEdits = {
    findScope,
    dispatch,
    // A scenario can also receive a publication from an independent editor.
    publishChange,
    get revision() { return revision; },
    get history() { return history; },
    // A held publication can expose one project's buttons. Workspace
    // chronology and actual undo/redo are covered by the Rust host.
    projectHistory(id, undo, redo = null) {
      return {...history, projects:[[id, {undo, redo}]]};
    },
    get dirty() { return host.__layoutDocument.projects.filter(p => dirty.has(p.id)).map(p => p.id); },
    version: owner => versions.get(owner) ?? 0,
  };
}

module.exports = {installLayoutEdits};
