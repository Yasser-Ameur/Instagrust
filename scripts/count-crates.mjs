// Counts the packages the production build of one workspace package compiles (DESIGN 6.6,
// ADR-53 as amended by DECISIONS Revision 26).
//
//   cargo metadata --format-version 1 | node scripts/count-crates.mjs sn-server [--all]
//
// The budget is a supply chain limit (DECISIONS Revision 43), so the figure counts the packages
// from outside the workspace only: the workspace's own crates are our code and leave the count.
// `--all` counts them too, which is what `cargo tree` lists, so CI can check the script against it.
//
// Production builds `cargo build -p <package>` with its default features on
// x86_64-unknown-linux-gnu, so the build host and the target are that platform. The script walks
// the declared dependencies from the package as cargo's feature resolver (version 2) activates
// them: normal and build dependency edges (build scripts and proc macros are supply chain too),
// no dev dependencies, an optional dependency only when a feature turns it on, `dep?/feature`
// only for a dependency already on, and features unified per package, separately for what is
// built for the build host (build dependencies, proc macros and everything under them) and for
// the target. Every platform condition, of a target or of a build host dependency, is evaluated
// for x86_64-unknown-linux-gnu, so the figure is the same on any machine. It prints the number of
// unique (name, version) pairs, the package itself included; two versions of one crate count
// twice.
//
// The resolve graph of `cargo metadata` is not walked directly: it lists edges to optional
// dependencies the build never turns on, and it does not tell which features a build activates.
// `cargo tree --target` is not used either: it resolves build host dependencies for the machine
// that runs it.

const TARGET = 'x86_64-unknown-linux-gnu';

// The cfg values of the target in a release build, as
// `rustc --print cfg --target x86_64-unknown-linux-gnu` lists them.
const CFG = {
  flags: new Set(['unix']),
  values: {
    target_abi: [''],
    target_arch: ['x86_64'],
    target_endian: ['little'],
    target_env: ['gnu'],
    target_family: ['unix'],
    target_feature: ['fxsr', 'sse', 'sse2'],
    target_has_atomic: ['8', '16', '32', '64', 'ptr'],
    target_os: ['linux'],
    target_pointer_width: ['64'],
    target_vendor: ['unknown'],
    panic: ['unwind'],
  },
};

function platformHolds(target) {
  if (target === null || target === undefined) return true;
  if (!target.startsWith('cfg(')) return target === TARGET;
  const parser = new CfgParser(target.slice(4, -1));
  const result = parser.expr();
  parser.end();
  return result;
}

// A parser for the cfg() grammar: all(...), any(...), not(...), key = "value" and bare names.
class CfgParser {
  constructor(text) {
    this.tokens = text.match(/"[^"]*"|[A-Za-z_][A-Za-z0-9_]*|[(),=]/g) ?? [];
    this.pos = 0;
  }

  peek() {
    return this.tokens[this.pos];
  }

  next() {
    const token = this.tokens[this.pos++];
    if (token === undefined) throw new Error('unexpected end of cfg expression');
    return token;
  }

  expect(token) {
    const got = this.next();
    if (got !== token) throw new Error(`expected ${token} in cfg expression, got ${got}`);
  }

  end() {
    if (this.pos !== this.tokens.length) throw new Error('trailing tokens in cfg expression');
  }

  list() {
    this.expect('(');
    const items = [];
    while (this.peek() !== ')') {
      items.push(this.expr());
      if (this.peek() === ',') this.next();
    }
    this.expect(')');
    return items;
  }

  expr() {
    const name = this.next();
    if (name === 'all' && this.peek() === '(') return this.list().every(Boolean);
    if (name === 'any' && this.peek() === '(') return this.list().some(Boolean);
    if (name === 'not' && this.peek() === '(') {
      const items = this.list();
      if (items.length !== 1) throw new Error('not() takes one expression');
      return !items[0];
    }
    if (this.peek() === '=') {
      this.next();
      const value = this.next().slice(1, -1);
      return (CFG.values[name] ?? []).includes(value);
    }
    return CFG.flags.has(name);
  }
}

const [packageName, option, ...extra] = process.argv.slice(2);
if (!packageName || extra.length > 0 || (option !== undefined && option !== '--all')) {
  console.error(
    'usage: cargo metadata --format-version 1 | node scripts/count-crates.mjs <package> [--all]',
  );
  process.exit(2);
}
const withWorkspace = option === '--all';

const chunks = [];
for await (const chunk of process.stdin) chunks.push(chunk);
const metadata = JSON.parse(Buffer.concat(chunks).toString('utf8'));

const packages = new Map(metadata.packages.map((p) => [p.id, p]));
const nodes = new Map(metadata.resolve.nodes.map((n) => [n.id, n]));

const roots = metadata.workspace_members.filter((id) => packages.get(id)?.name === packageName);
if (roots.length !== 1) {
  console.error(`no single workspace package named ${packageName}`);
  process.exit(2);
}

const isProcMacro = (pkg) => pkg.targets.some((t) => t.kind.includes('proc-macro'));
// The name a feature string uses for a dependency: its rename, else its package name.
const depKey = (dep) => dep.rename ?? dep.name;

// The package a declared dependency resolved to: the resolve node's edge to a package of that
// name carrying the same kind and platform (a rename, when given, names the edge).
function resolvedId(node, dep) {
  const kind = dep.kind ?? null;
  const target = dep.target ?? null;
  const edge = node.deps.find(
    (d) =>
      packages.get(d.pkg).name === dep.name &&
      (dep.rename === null || dep.rename === undefined || d.name === dep.rename.replaceAll('-', '_')) &&
      d.dep_kinds.some((k) => k.kind === kind && (k.target ?? null) === target),
  );
  if (!edge) throw new Error(`no resolved package for ${dep.name} of ${node.id}`);
  return edge.pkg;
}

// A unit is a package built for the target or for the build host, with its unified features.
const units = new Map();
function unitFor(pkgId, host) {
  const key = `${host ? 'host' : 'target'} ${pkgId}`;
  let unit = units.get(key);
  if (!unit) {
    unit = { pkgId, host, features: new Set() };
    units.set(key, unit);
  }
  return unit;
}

// Adds `features` to a unit; true when one was new.
function request(unit, features) {
  let added = false;
  for (const f of features) {
    if (!unit.features.has(f)) {
      unit.features.add(f);
      added = true;
    }
  }
  return added;
}

// What a unit's features turn on: the optional dependencies (by key), the features asked of a
// dependency, and the weak ones, asked only if that dependency is on.
function expand(pkg, requested) {
  const table = pkg.features ?? {};
  const optional = new Set(pkg.dependencies.filter((d) => d.optional).map(depKey));
  const explicit = new Set(
    Object.values(table)
      .flat()
      .filter((v) => v.startsWith('dep:'))
      .map((v) => v.slice(4)),
  );
  const enabled = new Set();
  const asked = new Map();
  const weak = new Map();
  const add = (map, key, feature) => {
    if (!map.has(key)) map.set(key, new Set());
    map.get(key).add(feature);
  };
  const seen = new Set();
  const stack = [...requested];
  while (stack.length > 0) {
    const f = stack.pop();
    if (seen.has(f)) continue;
    seen.add(f);
    if (f.startsWith('dep:')) {
      enabled.add(f.slice(4));
    } else if (f.includes('?/')) {
      const [key, feature] = f.split('?/');
      add(weak, key, feature);
    } else if (f.includes('/')) {
      const [key, feature] = f.split('/');
      add(asked, key, feature);
      if (optional.has(key)) {
        enabled.add(key);
        if (!explicit.has(key)) stack.push(key);
      }
    } else if (f in table) {
      stack.push(...table[f]);
    } else if (optional.has(f) && !explicit.has(f)) {
      enabled.add(f);
    }
  }
  return { enabled, asked, weak };
}

// Fixed point: features only grow, and every pass walks every unit again, so a weak feature
// whose dependency turns on later is applied in a later pass.
request(unitFor(roots[0], false), ['default']);
for (let changed = true; changed; ) {
  changed = false;
  for (const unit of [...units.values()]) {
    const pkg = packages.get(unit.pkgId);
    const node = nodes.get(unit.pkgId);
    const { enabled, asked, weak } = expand(pkg, unit.features);
    for (const dep of pkg.dependencies) {
      if (dep.kind === 'dev') continue;
      if (!platformHolds(dep.target)) continue;
      const key = depKey(dep);
      if (dep.optional && !enabled.has(key)) continue;
      const depId = resolvedId(node, dep);
      const depPkg = packages.get(depId);
      const host = unit.host || dep.kind === 'build' || isProcMacro(depPkg);
      const features = [...dep.features, ...(asked.get(key) ?? []), ...(weak.get(key) ?? [])];
      if (dep.uses_default_features && 'default' in (depPkg.features ?? {})) features.push('default');
      const before = units.size;
      if (request(unitFor(depId, host), features) || units.size !== before) changed = true;
    }
  }
}

const members = new Set(metadata.workspace_members);
const pairs = new Set();
for (const unit of units.values()) {
  if (!withWorkspace && members.has(unit.pkgId)) continue;
  const pkg = packages.get(unit.pkgId);
  pairs.add(`${pkg.name} ${pkg.version}`);
}
console.log(pairs.size);
