const demos = {
  laravel: {
    site: 'https://laravel.com/',
    name: 'Laravel', type: 'Frameworks', title: 'Order history',
    text: 'Filter orders by shipping status and see how product prices determine each total.',
    tags: ['Eloquent ORM', 'MySQL', 'Redis'],
    method: "Eloquent loads the products for each order with Order::with('product'). Each total is the unit price multiplied by the quantity ordered.",
  },
  wordpress: {
    site: 'https://wordpress.org/',
    name: 'WordPress', type: 'CMS', title: 'Field notes',
    text: 'Browse outdoor stories by activity using a custom field on each post.',
    tags: ['WP_Query', 'Post Meta', 'Redis'],
    method: 'WordPress uses WP_Query to find published posts that match the selected activity, stored as post metadata.',
  },
  yii: {
    site: 'https://www.yiiframework.com/',
    name: 'Yii', type: 'Frameworks', title: 'Warehouse inventory',
    text: 'Check stock by category across warehouses, starting with the items running low.',
    tags: ['ActiveRecord', 'MySQL', 'Redis'],
    method: 'A Yii web controller calls ActiveRecord to filter products by category and sort them by the number of units in stock.',
  },
  symfony: {
    site: 'https://symfony.com/',
    name: 'Symfony', type: 'Frameworks', title: 'Delivery times',
    text: 'Compare average and longest delivery times across carriers and destinations.',
    tags: ['Doctrine DBAL', 'MySQL', 'Redis'],
    method: 'Symfony routes the request to a controller. Doctrine QueryBuilder groups delivered orders by carrier and city to calculate transit times in hours.',
  },
  codeigniter: {
    site: 'https://codeigniter.com/',
    name: 'CodeIgniter', type: 'Frameworks', title: 'Workshop registration',
    text: 'Browse workshops by skill level and check how many spots are still available.',
    tags: ['Model', 'MySQLi', 'Redis'],
    method: 'CodeIgniter uses WorkshopModel and MySQLi to fetch workshops in order of enrollment. Each row shows the number of seats left.',
  },
  redis: {
    site: 'https://redis.io/',
    name: 'Redis', type: 'Extensions', title: 'Best sellers',
    text: 'Rank products by units sold across all orders or within a single category.',
    tags: ['Sorted Set', 'PDO', 'phpredis'],
    method: 'PDO totals the units sold for each product. The Redis extension writes these scores with ZADD and reads the ranking with ZREVRANGE.',
  },
}

const main = document.querySelector('main')
const route = location.pathname.split('/')[1]
const escapeHtml = value => String(value).replaceAll('&', '&amp;').replaceAll('<', '&lt;')
  .replaceAll('>', '&gt;').replaceAll('"', '&quot;').replaceAll("'", '&#39;')
const columnLabel = key => key === 'sku' ? 'SKU' : key[0].toUpperCase() + key.slice(1).replaceAll('_', ' ')
const logo = id => `<img class="logo" src="/icons/${id}.svg" width="42" height="42" alt="">`
const arrow = '<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 19 19 5M5 5h14v14"/></svg>'
const projectLinks = id => `<div class="project-links">
  <a class="open-project" href="/projects/${id}/">Open ${demos[id].name} →</a>
  <a href="${demos[id].site}" target="_blank" rel="noopener" aria-label="${demos[id].name} official site">Official site ↗</a>
</div>`
const back = '<a class="back" href="/">← All examples</a>'
const online = '<i class="dot"></i>'
const tabs = items => items.map((text, i) =>
  `<button type="button" aria-pressed="${i === 0}">${escapeHtml(text)}</button>`).join('')

async function get(path) {
  const response = await fetch(path, { signal: AbortSignal.timeout(15000) })
  if (!response.ok) throw new Error('HTTP ' + response.status)
  const result = await response.json()
  const valid = path === '/api/runtime'
    ? result.mysql && result.redis
    : Array.isArray(result.rows) && path.split('?')[0] === '/api/' + result.demo
  if (!valid || result.engine !== 'php-rs') throw new Error('Unexpected response')
  return result
}

function overview() {
  main.innerHTML = `
    <section class="hero">
      <div class="wrap">
        <img class="chip" src="/chip.svg" alt="">
        <div class="intro">
          <div id="status" class="status">Connecting to php-rs…</div>
          <h1><span>PHP</span> apps on php-rs</h1>
          <p>Explore live PHP applications backed by MySQL and Redis. Run a query, then repeat it to see the cache at work.</p>
          <a class="environment" href="/runtime/">Explore the runtime <span>→</span></a>
        </div>
      </div>
    </section>
    <section class="wrap catalog">
      <div class="section-head"><h2>Live examples <small>6</small></h2>
        <div class="tabs" aria-label="Example categories">${tabs(['All', 'Frameworks', 'CMS', 'Extensions'])}</div>
      </div>
      <div class="cards">
        ${Object.entries(demos).map(([id, demo]) => `
          <div class="card" data-type="${demo.type}" id="${id}">
            <div class="card-head">${logo(id)}
              <div><h3><a class="inspect" href="/${id}/" aria-label="Inspect ${demo.name} data">${demo.name}</a></h3><span class="version"></span></div>
              <span class="arrow">${arrow}</span>
            </div>
            <strong>${demo.title}</strong>
            <p>${demo.text}</p>
            <div class="tags">${demo.tags.map(tag => `<span>${tag}</span>`).join('')}</div>
            ${projectLinks(id)}
            <div class="result">Loading…</div>
          </div>`).join('')}
      </div>
      <p class="hint">Each time includes framework startup and data retrieval on the server. Select a framework name to inspect its data and cache status.</p>
    </section>`
  document.querySelectorAll('.tabs button').forEach(button => {
    button.onclick = () => {
      document.querySelectorAll('.tabs button').forEach(b => b.setAttribute('aria-pressed', b === button))
      document.querySelectorAll('.card').forEach(card => {
        card.hidden = button.textContent !== 'All' && card.dataset.type !== button.textContent
      })
      document.querySelector('h2 small').textContent = document.querySelectorAll('.card:not([hidden])').length
    }
  })
  const status = document.querySelector('#status')
  get('/api/runtime').then(data => {
    status.innerHTML = `${online} php-rs ${escapeHtml(data.build.split(' ')[1])} <b></b> PHP ${escapeHtml(data.php)}`
  }).catch(() => { status.textContent = 'Runtime unavailable' })
  for (const id of Object.keys(demos)) {
    const card = document.getElementById(id)
    const result = card.querySelector('.result')
    get('/api/' + id).then(data => {
      card.querySelector('.version').textContent = 'v' + data.version
      result.innerHTML = `<span>${online}Online</span><span title="Server processing time">${Number(data.elapsed_ms)} ms</span>`
    }).catch(() => { result.innerHTML = '<span class="error">Request failed. Open to retry.</span>' })
  }
}

function failed(element, retry) {
  element.innerHTML = '<p class="error">Could not load the data. Please try again.</p><button>Retry</button>'
  element.querySelector('button').onclick = retry
}

async function runtime() {
  document.title = 'Runtime · php-rs'
  main.innerHTML = `<section class="wrap detail">${back}<h1>Runtime</h1>
    <div class="panel" aria-live="polite">Reading runtime details…</div></section>`
  const panel = document.querySelector('.panel')
  try {
    const data = await get('/api/runtime')
    const info = { 'Engine': data.build, 'PHP compatibility target': data.php, 'SAPI': data.sapi,
      MySQL: data.mysql, Redis: data.redis, 'Rust compiler': data.build_details[2].replace(/^Rust compiler /, ''),
      'Built at': data.build_details[3].replace(/^Build time /, ''), 'Source revision': data.build_details[4].replace(/^Git commit /, '') }
    panel.innerHTML = `<div class="section-head"><h2>Server details</h2><button>Check again</button></div>
      <dl>${Object.entries(info).map(([k, v]) => `<div><dt>${k}</dt><dd>${escapeHtml(v)}</dd></div>`).join('')}</dl>
      <h2>Loaded extensions <small>${data.extensions.length}</small></h2>
      <div class="tags">${data.extensions.sort().map(e => `<span>${escapeHtml(e)}</span>`).join('')}</div>
      <a class="raw" href="/api/runtime" target="_blank" rel="noopener">View JSON ↗</a>`
    panel.querySelector('button').onclick = runtime
  } catch { failed(panel, runtime) }
}

function detail(demo) {
  document.title = demo.name + ' · ' + demo.title + ' · php-rs'
  main.innerHTML = `<section class="wrap detail">
    ${back}
    <h1>${logo(route)} ${demo.name} <span>${demo.title}</span></h1>
    <p>${demo.method}</p>
    ${projectLinks(route)}
    <div class="panel">
      <div class="section-head">
        <div class="tabs"></div>
        <div class="controls"><button id="repeat">Repeat request</button><button id="fresh">Query database</button></div>
      </div>
      <div class="trace" aria-live="polite"></div>
      <div id="content"></div>
    </div>
    <p class="hint">Redis stores each result for 60 seconds. Select <strong>Query database</strong> to refresh the cache, then <strong>Repeat request</strong> to see a cache hit. Server time covers routing through data retrieval.</p>
  </section>`
  const trace = document.querySelector('.trace')
  const filters = document.querySelector('.tabs')
  const content = document.querySelector('#content')
  let filter = ''
  let rows = []
  let page = 0
  function draw() {
    if (!rows.length) {
      content.innerHTML = '<p>No matching records. Try a different filter.</p>'
      return
    }
    const start = page * 10
    const visible = rows.slice(start, start + 10)
    const table = `<div class="scroll"><table>
      <thead><tr>${Object.keys(rows[0]).map(k => `<th>${escapeHtml(columnLabel(k))}</th>`).join('')}</tr></thead>
      <tbody>${visible.map(row => `<tr>${Object.entries(row).map(([key, v]) => `<td data-label="${escapeHtml(columnLabel(key))}">${escapeHtml(v)}</td>`).join('')}</tr>`).join('')}</tbody>
      </table></div>`
    content.innerHTML = (route === 'wordpress' ? `<div class="articles">${visible.map(row =>
      `<article><small>${escapeHtml(row.topic)}</small><h3>${escapeHtml(row.title)}</h3><p>${escapeHtml(row.body)}</p></article>`).join('')}</div>` : table)
      + `<div class="pages">${rows.length} ${rows.length === 1 ? 'record' : 'records'} ${rows.length > 10 ? `<button id="prev" ${page ? '' : 'disabled'}>Previous</button>
        ${page + 1} / ${Math.ceil(rows.length / 10)} <button id="next" ${start + 10 >= rows.length ? 'disabled' : ''}>Next</button>` : ''}</div>`
    if (rows.length > 10) {
      function turn(step) {
        page += step
        draw()
        if (trace.getBoundingClientRect().top < 0) trace.scrollIntoView()
      }
      document.querySelector('#prev').onclick = () => turn(-1)
      document.querySelector('#next').onclick = () => turn(1)
    }
  }
  async function request(fresh = false) {
    document.querySelectorAll('button').forEach(button => { button.disabled = true })
    trace.textContent = 'Loading…'
    const path = '/api/' + route + '?filter=' + encodeURIComponent(filter) + (fresh ? '&fresh=1' : '')
    try {
      const data = await get(path)
      filters.innerHTML = tabs(['All', ...data.filters])
      filters.querySelectorAll('button').forEach((button, i) => {
        const value = i ? data.filters[i - 1] : ''
        button.setAttribute('aria-pressed', value === filter)
        button.onclick = () => { filter = value; page = 0; request() }
      })
      const cache = { HIT: 'From cache', MISS: 'From database', REFRESH: 'Cache refreshed' }[data.cache] ?? 'Unknown'
      trace.innerHTML = `<span>${online} php-rs · ${demo.name} ${escapeHtml(data.version)}</span>
        <span>${Number(data.elapsed_ms)} ms</span>
        <span>Redis ${escapeHtml(data.cache)} · ${cache} · TTL ${Number(data.ttl)} s</span>
        <a href="${escapeHtml(path)}" target="_blank" rel="noopener">View JSON ↗</a>`
      rows = data.rows
      draw()
    } catch {
      trace.textContent = ''
      failed(content, () => request(fresh))
    } finally {
      document.querySelectorAll('.controls button, .tabs button').forEach(button => { button.disabled = false })
    }
  }
  document.querySelector('#repeat').onclick = () => request()
  document.querySelector('#fresh').onclick = () => request(true)
  request()
}

document.querySelector(route === 'runtime' ? '#runtime-link' : '#home-link').classList.add('active')
if (route === 'runtime') runtime()
else if (demos[route]) detail(demos[route])
else overview()
