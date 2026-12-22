// Seeded synthetic feed logs for the offline measurement of stage 2 ranking (DECISIONS Revision 82).
//
//   node bench/stage2/gen.mjs gen   <dir> [seed]            writes <dir>/own/*.csv and <dir>/rows.csv
//   node bench/stage2/gen.mjs split <dir> <metrics.json>    cuts rows.csv into <dir>/features/{train,valid,test}.csv
//   node bench/stage2/gen.mjs scores <dir> <models dir> <candidate> <name>
//                                                          writes <dir>/<name>.csv from the models' scores
//
// Everything here is generated. A hidden taste of each viewer and a hidden topic of each post decide
// what is liked, so a ranker can only be better by what the 13 FEATURES_V1 values (and, for
// matrix factorisation, the history) reveal of them. Nothing in it says anything about real users:
// the numbers it produces describe this generator and the code, never a population.
//
// Viewers follow authors whose topic matches their taste. Each day a viewer opens the feed with
// probability OPEN, is served the newest posts of the followed authors that the stage 1 score
// (DESIGN 4.7.3, with noise) puts first, and reacts with probabilities that depend on the match
// of taste and topic, the position, the post's counters at that moment and the viewer's own past
// engagements with its author. Counters grow as the reactions happen, so every feature is what the
// server would have logged at that moment.

import fs from 'node:fs';
import path from 'node:path';

const BASE_MS = 1_760_000_000_000;
const DAY_MS = 86_400_000;
const USERS = 1600;
const AUTHORS = 300;
const DAYS = 63;
const FOLLOWS = 25;
const OPEN = 0.55;
const SERVED = 12;
const DIM = 6;
const CLUSTERS = 5;
const FEATURES = [
  'age_hours', 'likes', 'comments', 'views', 'completions', 'author_followers', 'is_video',
  'is_reel', 'caption_chars', 'viewer_follows_author', 'viewer_author_likes_30d',
  'viewer_author_comments_30d', 'position',
];
const LABELS = ['completed', 'rewatch', 'shared', 'commented', 'saved', 'fast_skip', 'not_interested'];

function rng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const sigmoid = (x) => 1 / (1 + Math.exp(-x));

function gen(dir, seed) {
  const r = rng(seed);
  const normal = () => Math.sqrt(-2 * Math.log(1 - r())) * Math.cos(2 * Math.PI * r());
  const centres = Array.from({ length: CLUSTERS }, () =>
    Array.from({ length: DIM }, () => normal()).map((x, _, v) => x / Math.hypot(...v)));
  const unit = (v) => v.map((x) => x / Math.hypot(...v));
  const noisy = (c, s) => unit(c.map((x) => x + s * normal()));
  const dot = (a, b) => a.reduce((s, x, i) => s + x * b[i], 0);

  // Authors, from Zipf popularity; each has a topic near one centre.
  const authors = Array.from({ length: AUTHORS }, (_, i) => ({
    id: 10_000 + i,
    weight: 1 / (i + 1) ** 0.9,
    topic: noisy(centres[i % CLUSTERS], 0.35),
    followers: 0,
  }));
  const totalWeight = authors.reduce((s, a) => s + a.weight, 0);

  // Viewers, with a taste near one centre, and the authors they follow.
  const users = Array.from({ length: USERS }, (_, i) => {
    const taste = noisy(centres[Math.floor(r() * CLUSTERS)], 0.35);
    const follows = new Set();
    while (follows.size < FOLLOWS) {
      let x = r() * totalWeight;
      let pick = authors[0];
      for (const a of authors) {
        x -= a.weight;
        if (x <= 0) { pick = a; break; }
      }
      // a followed author usually matches the taste
      if (dot(taste, pick.topic) > 0 || r() < 0.2) follows.add(pick.id);
    }
    return { id: 100 + i, taste, follows, seen: new Set(), likesBy: new Map(), commentsBy: new Map() };
  });
  const byAuthor = new Map(authors.map((a) => [a.id, a]));
  for (const u of users) for (const f of u.follows) byAuthor.get(f).followers += 1;

  // Posts: popular authors post more.
  const posts = [];
  let pid = 50_000;
  for (let d = 0; d < DAYS; d += 1) {
    for (const a of authors) {
      const rate = 0.15 + 12 * (a.weight / authors[0].weight);
      let n = Math.floor(rate) + (r() < rate - Math.floor(rate) ? 1 : 0);
      while (n-- > 0) {
        const k = r();
        const kind = k < 0.65 ? 'photo' : k < 0.75 ? 'video' : 'reel';
        posts.push({
          id: pid++, author: a.id, at: BASE_MS + d * DAY_MS + Math.floor(r() * DAY_MS), kind,
          topic: noisy(a.topic, 0.3), caption: Math.floor(-Math.log(1 - r()) * 80),
          likes: 0, comments: 0, views: 0, completions: 0,
        });
      }
    }
  }
  posts.sort((x, y) => x.at - y.at);
  const postsOf = new Map();
  for (const p of posts) {
    if (!postsOf.has(p.author)) postsOf.set(p.author, []);
    postsOf.get(p.author).push(p);
  }

  const imp = ['ts_ms,viewer_id,post_id'];
  const views = ['ts_ms,viewer_id,post_id,completed'];
  const eng = ['ts_ms,viewer_id,post_id,kind'];
  const rows = [['ts_ms', 'viewer_id', 'post_id', 'viewed', ...FEATURES, ...LABELS].join(',')];
  const postTimes = ['viewer_id,post_id,post_ms'];

  for (let d = 0; d < DAYS; d += 1) {
    const dayStart = BASE_MS + d * DAY_MS;
    // The order of viewers within a day does not matter to the generator; shuffling keeps the
    // counters from favouring the low ids.
    const order = users.map((u, i) => [r(), i]).sort((x, y) => x[0] - y[0]).map((x) => users[x[1]]);
    for (const u of order) {
      if (r() >= OPEN) continue;
      const now = dayStart + Math.floor(r() * DAY_MS);
      const cands = [];
      for (const f of u.follows) {
        for (const p of postsOf.get(f) ?? []) {
          if (p.at > now || now - p.at > 72 * 3_600_000 || u.seen.has(p.id)) continue;
          const age = (now - p.at) / 3_600_000;
          const s0 = (p.likes + 2 * p.comments + 5 * p.completions + 1) / (age + 2) ** 1.5;
          cands.push([s0 * Math.exp(0.3 * normal()), p]);
        }
      }
      cands.sort((x, y) => y[0] - x[0]);
      const served = cands.slice(0, SERVED);
      for (let pos = 0; pos < served.length; pos += 1) {
        const p = served[pos][1];
        const ts = now + pos * 3000;
        u.seen.add(p.id);
        const a = dot(u.taste, p.topic);
        const eps = 0.5 * normal();
        const reel = p.kind === 'reel';
        const video = p.kind !== 'photo';
        const ageH = (ts - p.at) / 3_600_000;
        const affL = [...(u.likesBy.get(p.author) ?? [])].filter((t) => ts - t <= 30 * DAY_MS).length;
        const affC = [...(u.commentsBy.get(p.author) ?? [])].filter((t) => ts - t <= 30 * DAY_MS).length;
        const f = [
          ageH, p.likes, p.comments, p.views, p.completions, byAuthor.get(p.author).followers,
          video ? 1 : 0, reel ? 1 : 0, p.caption, 1, affL, affC, pos,
        ];
        const viewed = r() < 0.9;
        const pc = sigmoid((video ? -0.2 : -0.9) + 2.2 * a + 0.4 * reel - 0.05 * pos + eps);
        const completed = viewed && r() < pc;
        const rewatch = completed && reel && r() < 0.12;
        const liked = r() < sigmoid(-4.0 + 2.6 * a + 0.35 * Math.log1p(p.likes) + 0.5 * Math.min(affL, 2) - 0.05 * pos + eps);
        const commented = r() < sigmoid(-5.6 + 2.0 * a + 0.4 * Math.min(affC, 2) + eps);
        const shared = r() < sigmoid(-6.0 + 2.0 * a + 0.15 * Math.log1p(p.likes) + eps);
        const fastSkip = reel && viewed && r() < sigmoid(-0.6 - 2.6 * a - eps);
        const notInterested = r() < sigmoid(-6.5 - 2.2 * a - eps);
        if (viewed) {
          p.views += 1;
          views.push(`${ts + 500},${u.id},${p.id},${completed ? 1 : 0}`);
        }
        if (completed) p.completions += 1;
        if (liked) {
          p.likes += 1;
          eng.push(`${ts + 1000},${u.id},${p.id},1`);
          if (!u.likesBy.has(p.author)) u.likesBy.set(p.author, []);
          u.likesBy.get(p.author).push(ts);
        }
        if (commented) {
          p.comments += 1;
          eng.push(`${ts + 1100},${u.id},${p.id},3`);
          if (!u.commentsBy.has(p.author)) u.commentsBy.set(p.author, []);
          u.commentsBy.get(p.author).push(ts);
        }
        if (shared) eng.push(`${ts + 1200},${u.id},${p.id},8`);
        if (notInterested) eng.push(`${ts + 1300},${u.id},${p.id},5`);
        imp.push(`${ts},${u.id},${p.id}`);
        postTimes.push(`${u.id},${p.id},${p.at}`);
        rows.push([ts, u.id, p.id, viewed ? 1 : 0, ...f,
          completed ? 1 : 0, rewatch ? 1 : 0, shared ? 1 : 0, commented ? 1 : 0, 0,
          fastSkip ? 1 : 0, notInterested ? 1 : 0].join(','));
      }
    }
  }

  const own = path.join(dir, 'own');
  fs.mkdirSync(own, { recursive: true });
  const put = (name, lines) => fs.writeFileSync(path.join(own, name), `${lines.join('\n')}\n`);
  put('feed_impressions.csv', imp);
  put('view_events.csv', views);
  put('engagement_events.csv', eng);
  fs.writeFileSync(path.join(own, 'SYNTHETIC.txt'),
    `generated by bench/stage2/gen.mjs, seed ${seed}; no user is in it\n`);
  fs.writeFileSync(path.join(dir, 'rows.csv'), `${rows.join('\n')}\n`);
  fs.writeFileSync(path.join(dir, 'post_times.csv'), `${postTimes.join('\n')}\n`);
  console.log(`${imp.length - 1} impressions, ${views.length - 1} views, ${eng.length - 1} engagements, ${posts.length} posts`);
}

function readLines(file) {
  return fs.readFileSync(file, 'utf8').split('\n').filter((l) => l.length > 0);
}

function split(dir, metricsFile) {
  const m = JSON.parse(fs.readFileSync(metricsFile, 'utf8'));
  const part = Object.values(m.parts)[0];
  const tVal = part.t_val_ms;
  const tTest = part.t_test_ms;
  if (!Number.isFinite(tVal) || !Number.isFinite(tTest)) throw new Error('no split times in metrics.json');
  const [header, ...rows] = readLines(path.join(dir, 'rows.csv'));
  const cols = header.split(',');
  const posAt = cols.indexOf('position');
  const out = path.join(dir, 'features');
  fs.mkdirSync(out, { recursive: true });
  const train = [header];
  const valid = [header];
  const test = [header];
  for (const line of rows) {
    const ts = Number(line.slice(0, line.indexOf(',')));
    if (ts < tVal) train.push(line);
    else if (ts < tTest) valid.push(line);
    else {
      // the server scores every candidate as if it were shown first (DESIGN 4.7.3)
      const f = line.split(',');
      f[posAt] = '0';
      test.push(f.join(','));
    }
  }
  for (const [name, lines] of [['train', train], ['valid', valid], ['test', test]]) {
    fs.writeFileSync(path.join(out, `${name}.csv`), `${lines.join('\n')}\n`);
  }
  console.log(`train ${train.length - 1}, valid ${valid.length - 1}, test ${test.length - 1} rows (t_val ${tVal}, t_test ${tTest})`);
}

// The value model of DESIGN 4.8.5: the example weights of crates/sn-rank/tests/value.rs.
const WEIGHTS = { completed: 5, rewatch: 3, shared: 4.5, commented: 13.5, fast_skip: -2, not_interested: -50 };

function scores(dir, modelsDir, kind, name) {
  const test = readLines(path.join(dir, 'features', 'test.csv'));
  const cols = test[0].split(',');
  const vi = cols.indexOf('viewer_id');
  const pi = cols.indexOf('post_id');
  const postAt = new Map(readLines(path.join(dir, 'post_times.csv')).slice(1).map((l) => {
    const [, p, at] = l.split(',');
    return [p, Number(at)];
  }));
  const per = {};
  if (kind === 'model') {
    for (const [event] of Object.entries(WEIGHTS)) {
      per[event] = readLines(path.join(modelsDir, `score_${event}.txt`)).map(Number);
      if (per[event].length !== test.length - 1) throw new Error(`${event}: ${per[event].length} scores for ${test.length - 1} rows`);
    }
  }
  const out = ['viewer_id,post_id,score'];
  for (let i = 1; i < test.length; i += 1) {
    const f = test[i].split(',');
    let s = 0;
    if (kind === 'model') for (const [event, w] of Object.entries(WEIGHTS)) s += w * per[event][i - 1];
    else if (kind === 'chronological') s = postAt.get(f[pi]);
    else throw new Error(`unknown kind ${kind}`);
    out.push(`${f[vi]},${f[pi]},${s}`);
  }
  fs.writeFileSync(path.join(dir, `${name}.csv`), `${out.join('\n')}\n`);
  console.log(`${out.length - 1} scores for ${name}`);
}

const [cmd, dir, a, b, c] = process.argv.slice(2);
if (cmd === 'gen') gen(dir, Number(a ?? 7));
else if (cmd === 'split') split(dir, a);
else if (cmd === 'scores') scores(dir, a, b, c);
else {
  console.error('usage: gen.mjs gen|split|scores ...');
  process.exit(2);
}
