// PLAYWRIGHT_MODULE=/path/to/playwright-core node web/scripts/test-context-menu.mjs
// Uses an isolated Vite fixture and Chromium; never connects to the desktop app or engine.
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'
import { mkdtemp } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createServer, transformWithEsbuild } from 'vite'

const require = createRequire(import.meta.url)
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright-core')
const root = fileURLToPath(new URL('../', import.meta.url))
const fixture = `
import React, {useState} from 'react'
import {createRoot} from 'react-dom/client'
import {AppContextMenu,useContextActions} from '/src/AppContextMenu.tsx'
import {TextCommit} from '/src/controls.tsx'
import '/src/styles.css'
window.fixture = { clipboard:'paste text',reject:false,defer:false,settings:0,blurs:0,commits:0,action:'',reads:0,writes:0 }
const clipboard = {
  async readText() { window.fixture.reads++; if(window.fixture.reject) throw Error('denied'); if(window.fixture.defer) return new Promise(resolve=>window.resolveClipboard=resolve); return window.fixture.clipboard },
  async writeText(text) { window.fixture.writes++; if(window.fixture.reject) throw Error('denied'); window.fixture.clipboard=text }
}
function Canvas() {
  useContextActions((target,point) => {
    if(target.closest('[data-node]')) return [
      {label:'Inspect node',onSelect:()=>{window.fixture.action='inspect'}},
      {label:'Unavailable action',disabled:true,onSelect:()=>{throw Error('disabled action ran')}},
      {separator:true},
      {label:'Remove node',danger:true,onSelect:()=>{window.fixture.action='remove'}},
    ]
    if(target.closest('[data-canvas]')) return [{label:'Fit canvas',onSelect:()=>{window.fixture.action='fit:'+point.x+','+point.y}}]
    return null
  })
  return <div data-canvas style={{position:'fixed',inset:'390px 16px 16px',border:'1px solid var(--line)',background:'var(--canvas)'}}><button data-node style={{margin:20,padding:15,background:'var(--card)'}}>Synthetic audio node</button></div>
}
function Fixture() {
  const [draft,setDraft]=useState('alpha beta gamma'), [note,setNote]=useState('first line\\nsecond line'), [numeric,setNumeric]=useState('12345'), [issue,setIssue]=useState(''), [browser,setBrowser]=useState(false)
  return <AppContextMenu report={setIssue} clipboard={browser?undefined:clipboard} onSettings={()=>window.fixture.settings++}>
    <main style={{padding:16,display:'grid',gap:12,maxWidth:640}}>
      <label>Draft <input data-testid="draft" value={draft} onChange={e=>setDraft(e.target.value)} onBlur={()=>window.fixture.blurs++}/></label>
      <label>Number <input type="number" data-testid="number" value={numeric} onChange={e=>setNumeric(e.target.value)} onBlur={()=>window.fixture.blurs++}/></label>
      <textarea data-testid="textarea" value={note} onChange={e=>setNote(e.target.value)} onBlur={()=>window.fixture.blurs++}/>
      <div contentEditable suppressContentEditableWarning data-testid="editable" onBlur={()=>window.fixture.blurs++}>editable words here</div>
      <div style={{display:'flex',gap:8}}><input data-testid="readonly" readOnly value="read only"/><input data-testid="disabled" disabled value="disabled value"/><input data-testid="password" type="password" defaultValue="private"/></div>
      <TextCommit label="Committed name" value="Saved name" commit={async()=>{window.fixture.commits++}}/>
      <p data-testid="selection">Selectable diagnostic text</p>
      <div><button data-testid="dialog-open" onClick={()=>document.querySelector('dialog').showModal()}>Open dialog</button> <button data-testid="browser-mode" onClick={()=>setBrowser(!browser)}>Browser clipboard</button></div>
      <output role="status">{issue}</output>
    </main>
    <Canvas/>
    <dialog className="dialog" onCancel={e=>{e.preventDefault();window.fixture.action='dialog-cancel'}}><input data-testid="dialog-draft" defaultValue="dialog selection" onBlur={()=>window.fixture.blurs++}/><button onClick={()=>document.querySelector('dialog').close()}>Close dialog</button></dialog>
  </AppContextMenu>
}
document.documentElement.dataset.theme='dark'
document.documentElement.style.setProperty('--accent','#a5b4fc')
createRoot(document.getElementById('root')).render(<Fixture/>)
`
const fixtureId = '\0context-menu-fixture.tsx'
const server = await createServer({
  root,
  configFile: join(root, 'vite.config.ts'),
  server: { host: '127.0.0.1', port: 0, strictPort: false, open: false, hmr: false },
  plugins: [{
    name: 'context-menu-fixture',
    resolveId(id) { if (id === '/context-menu-fixture.tsx') return fixtureId },
    async load(id) { if (id === fixtureId) return (await transformWithEsbuild(fixture, 'context-menu-fixture.tsx', { loader:'tsx', jsx:'automatic' })).code },
    configureServer(dev) {
      dev.middlewares.use('/context-menu-test', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html')
        res.end(await dev.transformIndexHtml('/context-menu-test', '<!doctype html><html><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module" src="/context-menu-fixture.tsx"></script></body></html>'))
      })
    },
  }],
})
let browser
const results = []
const output = await mkdtemp(join(tmpdir(), 'cuttlefish-context-menu-'))
try {
  await server.listen()
  browser = await chromium.launch({ headless: true })
  const context = await browser.newContext({ viewport: { width: 1100, height: 800 }, permissions: ['clipboard-read', 'clipboard-write'] })
  await context.addInitScript(() => {
    window.__CUTTLEFISH_PLATFORM__ = 'macos'
    localStorage.setItem('cuttlefish.language', 'zh-CN')
  })
  const page = await context.newPage()
  const errors = []
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()) })
  await page.goto(`http://127.0.0.1:${server.httpServer.address().port}/context-menu-test`)
  await page.getByTestId('draft').waitFor()
  const menu = page.getByRole('menu')
  const item = name => menu.getByRole('menuitem', { name, exact: true })
  const state = () => page.evaluate(() => window.fixture)
  const field = page.getByTestId('draft')
  const select = async (locator, start, end) => locator.evaluate((el, [a,b]) => { el.focus(); el.setSelectionRange(a,b) }, [start,end])
  const settleMenu = async () => { await menu.waitFor({ state:'visible' }); await page.waitForFunction(()=>document.querySelector('[role=menu]') && getComputedStyle(document.querySelector('[role=menu]')).opacity === '1') }
  const open = async (locator, options) => { await locator.click({ button:'right', ...options }); await settleMenu() }
  const choose = async name => { await item(name).click(); await menu.waitFor({ state:'hidden' }) }
  const test = async (name, run) => { await run(); results.push(name); console.log(`ok ${results.length} - ${name}`) }

  await test('opening and Escape preserve a draft, focus, selection and blur count', async () => {
    await field.fill('alpha beta gamma')
    await select(field,6,10)
    const before=(await state()).blurs
    await open(field)
    assert.equal((await state()).blurs,before)
    await page.keyboard.press('Escape')
    assert.deepEqual(await field.evaluate(el=>[document.activeElement===el,el.selectionStart,el.selectionEnd,el.value]),[true,6,10,'alpha beta gamma'])
    assert.equal((await state()).blurs,before)
  })
  await test('copy writes only the original selected text through the injected clipboard', async () => {
    await open(field)
    await choose('复制')
    assert.equal((await state()).clipboard,'beta')
    assert.equal(await field.inputValue(),'alpha beta gamma')
  })
  await test('paste replaces the original selection and native Undo restores it', async () => {
    await page.evaluate(()=>window.fixture.clipboard='pasted')
    await open(field)
    await choose('粘贴')
    assert.equal(await field.inputValue(),'alpha pasted gamma')
    await open(field)
    assert.equal(await item('撤销').getAttribute('aria-disabled'),null)
    await choose('撤销')
    assert.equal(await field.inputValue(),'alpha beta gamma')
    await open(field)
    await choose('重做')
    assert.equal(await field.inputValue(),'alpha pasted gamma')
  })
  await test('cut preserves Undo and a rejected clipboard write never deletes text', async () => {
    await select(field,6,12)
    await open(field); await choose('剪切')
    assert.equal(await field.inputValue(),'alpha  gamma')
    assert.equal((await state()).clipboard,'pasted')
    await open(field); await choose('撤销')
    assert.equal(await field.inputValue(),'alpha pasted gamma')
    await select(field,6,12)
    await page.evaluate(()=>window.fixture.reject=true)
    await open(field); await choose('剪切')
    assert.equal(await field.inputValue(),'alpha pasted gamma')
    assert.match(await page.getByRole('status').textContent(),/无法访问剪贴板/)
    await page.evaluate(()=>window.fixture.reject=false)
  })
  await test('Select All and keyboard opening work without submitting TextCommit', async () => {
    const committed=page.getByRole('textbox',{name:'Committed name',exact:true})
    await committed.fill('Unsubmitted name')
    await committed.press('Shift+F10')
    await menu.waitFor({state:'visible'})
    await choose('全选')
    assert.deepEqual(await committed.evaluate(el=>[el.selectionStart,el.selectionEnd]),[0,16])
    assert.equal((await state()).commits,0)
    await open(committed); await page.keyboard.press('Escape')
    assert.equal((await state()).commits,0)
  })
  await test('read-only and disabled fields cannot be mutated; password cannot be copied', async () => {
    const read=page.getByTestId('readonly')
    await select(read,0,4); await open(read)
    for(const name of ['剪切','粘贴','撤销','重做']) assert.equal(await item(name).getAttribute('aria-disabled'),'true')
    await choose('复制'); assert.equal((await state()).clipboard,'read')
    await open(page.getByTestId('disabled'),{force:true})
    assert.equal(await item('粘贴').getAttribute('aria-disabled'),'true')
    await page.keyboard.press('Escape')
    const password=page.getByTestId('password')
    await select(password,0,7); await open(password)
    assert.equal(await item('复制').getAttribute('aria-disabled'),'true')
    assert.equal(await item('剪切').getAttribute('aria-disabled'),'true')
    await page.keyboard.press('Escape')
  })
  await test('textarea and contenteditable paste plain text with their selection', async () => {
    const area=page.getByTestId('textarea')
    await area.fill('line one\nline two'); await select(area,5,8)
    await page.evaluate(()=>window.fixture.clipboard='1\n2')
    await open(area); await choose('粘贴')
    assert.equal(await area.inputValue(),'line 1\n2\nline two')
    const editable=page.getByTestId('editable')
    await editable.evaluate(el=>{el.focus(); const s=getSelection(); const r=document.createRange();r.setStart(el.firstChild,9);r.setEnd(el.firstChild,14);s.removeAllRanges();s.addRange(r)})
    await page.evaluate(()=>window.fixture.clipboard='<b>plain</b>')
    await open(editable); await choose('粘贴')
    assert.equal(await editable.textContent(),'editable <b>plain</b> here')
    assert.equal(await editable.locator('b').count(),0)
  })
  await test('number fields preserve their native selection through paste and Undo', async () => {
    const numeric=page.getByTestId('number')
    await numeric.fill('12345')
    await numeric.press('Home')
    await numeric.press('Shift+ArrowRight'); await numeric.press('Shift+ArrowRight')
    await page.evaluate(()=>window.fixture.clipboard='98')
    const before=(await state()).blurs
    await open(numeric); await choose('粘贴')
    assert.equal(await numeric.inputValue(),'98345')
    assert.equal((await state()).blurs,before)
    await open(numeric); await choose('撤销')
    assert.equal(await numeric.inputValue(),'12345')
    await numeric.press('Home'); await numeric.press('Shift+ArrowRight'); await numeric.press('Shift+ArrowRight')
    await open(numeric); await choose('复制')
    assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),'12')
    await open(numeric); await choose('剪切')
    assert.equal(await numeric.inputValue(),'345')
    await open(numeric); await choose('撤销')
    assert.equal(await numeric.inputValue(),'12345')
  })
  await test('non-editable selected text copies before canvas actions', async () => {
    const selection=page.getByTestId('selection')
    await selection.evaluate(el=>{const s=getSelection();s.removeAllRanges();const r=document.createRange();r.selectNodeContents(el);s.addRange(r)})
    await open(selection); await choose('复制')
    assert.equal((await state()).clipboard,'Selectable diagnostic text')
  })
  await test('canvas resolver handles keyboard navigation, disabled items and danger actions', async () => {
    await page.evaluate(()=>getSelection().removeAllRanges())
    await open(page.locator('[data-node]'))
    assert.equal(await item('Remove node').getAttribute('class').then(c=>c.includes('app-context-danger')),true)
    await page.keyboard.press('End'); await page.keyboard.press('Enter')
    await menu.waitFor({state:'hidden'})
    assert.equal((await state()).action,'remove')
    await open(page.locator('[data-canvas]'),{position:{x:300,y:30}})
    await choose('Fit canvas'); assert.match((await state()).action,/^fit:/)
  })
  await test('menu fits the lower right corner and inherits dark and light tokens', async () => {
    await page.mouse.click(1096,796,{button:'right'}); await settleMenu()
    const bounds=await menu.boundingBox()
    assert.ok(bounds.x>=0 && bounds.y>=0 && bounds.x+bounds.width<=1093 && bounds.y+bounds.height<=793,JSON.stringify(bounds))
    await page.screenshot({path:join(output,'dark-corner.png')})
    await page.keyboard.press('Escape')
    await page.evaluate(()=>{document.documentElement.dataset.theme='light';document.documentElement.style.setProperty('--accent','#4f46e5')})
    await open(field)
    await page.screenshot({path:join(output,'light-text-menu.png')})
    await page.keyboard.press('Escape')
  })
  await test('dialog menu is in the top layer and Escape only dismisses the menu', async () => {
    await page.getByTestId('dialog-open').click()
    const dialog=page.locator('dialog')
    const draft=page.getByTestId('dialog-draft')
    await select(draft,7,16)
    const before=(await state()).blurs
    await open(draft)
    assert.equal(await menu.evaluate(el=>!!el.closest('dialog[open]')),true)
    assert.equal((await state()).blurs,before)
    await page.screenshot({path:join(output,'dialog-text-menu.png')})
    await page.keyboard.press('Escape')
    assert.equal(await dialog.getAttribute('open'),'')
    assert.deepEqual(await draft.evaluate(el=>[document.activeElement===el,el.selectionStart,el.selectionEnd]),[true,7,16])
    assert.equal((await state()).blurs,before)
    await page.getByRole('button',{name:'Close dialog',exact:true}).click()
  })
  await test('browser clipboard fallback performs actual copy and paste when permission is granted', async () => {
    await page.getByTestId('browser-mode').click()
    await field.fill('clipboard test'); await select(field,0,9)
    await open(field); await choose('复制')
    assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),'clipboard')
    await page.evaluate(()=>navigator.clipboard.writeText('Browser'))
    await open(field); await choose('粘贴')
    assert.equal(await field.inputValue(),'Browser test')
  })
  await test('native clipboard injection remains usable when browser clipboard permission is denied', async () => {
    const cdp=await context.newCDPSession(page)
    await cdp.send('Browser.setPermission',{permission:{name:'clipboard-read'},setting:'denied',origin:new URL(page.url()).origin})
    await select(field,0,7)
    await open(field); await choose('粘贴')
    assert.equal(await field.inputValue(),'Browser test')
    assert.match(await page.getByRole('status').textContent(),/无法访问剪贴板/)
    await page.getByTestId('browser-mode').click()
    await select(field,0,7)
    await page.evaluate(()=>window.fixture.clipboard='Native')
    await open(field); await choose('粘贴')
    assert.equal(await field.inputValue(),'Native test')
    await cdp.detach()
  })
  await test('a delayed clipboard read cannot overwrite a selection the user has moved', async () => {
    await select(field,0,6)
    await page.evaluate(()=>{window.fixture.defer=true;window.resolveClipboard=undefined})
    await open(field); await choose('粘贴')
    await page.waitForFunction(()=>typeof window.resolveClipboard==='function')
    await field.press('ArrowRight')
    await page.evaluate(async()=>{window.fixture.defer=false;window.resolveClipboard('Late');await Promise.resolve();await Promise.resolve()})
    assert.equal(await field.inputValue(),'Native test')
  })
  await test('a delayed clipboard read also respects numeric selections without DOM offsets', async () => {
    const numeric=page.getByTestId('number')
    await numeric.fill('12345');await numeric.press('Home');await numeric.press('Shift+ArrowRight');await numeric.press('Shift+ArrowRight')
    await page.evaluate(()=>{window.fixture.defer=true;window.resolveClipboard=undefined})
    await open(numeric);await choose('粘贴')
    await page.waitForFunction(()=>typeof window.resolveClipboard==='function')
    await numeric.press('ArrowRight')
    await page.evaluate(async()=>{window.fixture.defer=false;window.resolveClipboard('9');await Promise.resolve();await Promise.resolve()})
    assert.equal(await numeric.inputValue(),'12345')
  })
  await test('the global fallback exposes a working Settings action', async () => {
    await field.evaluate(el=>{el.setSelectionRange(0,0);el.blur();getSelection().removeAllRanges()})
    await page.mouse.click(1050,100,{button:'right'});await settleMenu()
    const before=(await state()).settings
    await choose('设置…')
    assert.equal((await state()).settings,before+1)
  })
  await test('the menu fits a narrow window at 125 percent text scale with reduced motion', async () => {
    await page.setViewportSize({width:280,height:500})
    await page.evaluate(()=>{document.documentElement.style.setProperty('--text-scale','1.25');document.documentElement.dataset.reduced='true'})
    await open(field)
    const bounds=await menu.boundingBox()
    assert.ok(bounds.x>=0 && bounds.y>=0 && bounds.x+bounds.width<=273 && bounds.y+bounds.height<=493,JSON.stringify(bounds))
    assert.equal(await menu.evaluate(el=>getComputedStyle(el).transitionDuration),'0s')
    await page.screenshot({path:join(output,'narrow-menu.png')})
    await page.keyboard.press('Escape')
  })
  assert.deepEqual(errors,[])
  console.log(`${results.length} context-menu integration checks passed. Screenshots: ${output}`)
} finally {
  await browser?.close()
  await server.close()
}
