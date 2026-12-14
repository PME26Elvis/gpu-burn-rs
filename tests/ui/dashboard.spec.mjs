import { test, expect } from '@playwright/test';
const themes=['studio','porcelain','obsidian','editorial','glass','blueprint','atelier'];
async function fixture(page) {
  const model={available:true,demo:false,token:'fixture-token',total:32400,count:2,scope_since:null,scope_total:32400,scope_count:2,session:null,last:{id:'past',target:18000,elapsed:18000,status:'completed'}};
  const writes=[];let denied=false;
  await page.route('**/api/**',async route=>{
    const req=route.request(),url=new URL(req.url()),since=url.searchParams.get('since');
    if(req.method()==='POST'){
      const body=req.postDataJSON();writes.push({path:url.pathname,body,token:req.headers()['x-session-token']});
      if(denied){await route.fulfill({status:409,json:{error:'A session is already active.'}});return;}
      if(req.headers()['x-session-token']!==model.token){await route.fulfill({status:403,json:{error:'Refresh the page.'}});return;}
      if(url.pathname==='/api/start'){
        model.session={id:'active',target:body.seconds,elapsed:0,status:'running'};model.count++;
      } else if(url.pathname==='/api/stop') {
        if(body.id!==model.session?.id){await route.fulfill({status:409,json:{error:'Stale session.'}});return;}
        model.last={...model.session,status:'interrupted'};model.session=null;
      }
    }
    const reply={...model,scope_since:since?new Date(since).toISOString().replace('.000Z','+00:00'):null,scope_total:since?7200:model.total,scope_count:since?1:model.count};
    await route.fulfill({json:reply});
  });
  const errors=[];page.on('pageerror',e=>errors.push(e.message));
  page.on('console',msg=>{if(msg.type()==='error'&&/Content Security Policy|Refused to execute|Refused to apply/.test(msg.text()))errors.push(msg.text());});
  await page.goto('/');await expect(page.locator('#status-label')).toHaveText('Ready');
  return {model,writes,errors,deny:()=>denied=true};
}

test('hours, local midnight, normalized UTC and download scope are consistent',async({page})=>{
  const {errors}=await fixture(page);
  await expect(page.locator('#total')).toHaveText('9.00');
  await expect(page.locator('#scope')).toHaveText('All time');
  await page.locator('#since').fill('2026-08-12');
  await expect(page.locator('#total')).toHaveText('2.00');
  await expect(page.locator('#scope')).toHaveText('Since Aug 12, 2026');
  await expect(page.locator('#total-download')).toHaveAttribute('href','/total.txt?since=2026-08-11T16%3A00%3A00.000Z');
  await page.locator('#all-time').click();await expect(page.locator('#total')).toHaveText('9.00');
  await page.reload();await expect(page.locator('#since')).toHaveValue('');
  expect(errors).toEqual([]);
});

test('presets and command console use one authenticated session API',async({page})=>{
  const {writes,errors}=await fixture(page);
  await page.locator('#start5').click();await expect(page.locator('#target')).toHaveText('05:00:00');
  await expect(page.locator('#start12')).toBeDisabled();
  await page.locator('#stop').click();await expect(page.locator('#status-label')).toHaveText('Ready');
  await page.locator('#run-mode').selectOption('max');
  await page.locator('#start12').click();await expect(page.locator('#target')).toHaveText('12:00:00');
  await page.locator('#stop').click();await expect(page.locator('#status-label')).toHaveText('Ready');
  await page.locator('#command-launcher').click();
  await page.locator('#command-input').fill('start 2.5');await page.locator('#command-input').press('Enter');
  await expect(page.locator('#target')).toHaveText('02:30:00');await expect(page.locator('#command-log')).toContainText('Start accepted');
  await page.locator('#command-input').fill('status');await page.locator('#command-input').press('Enter');
  await expect(page.locator('#command-log')).toContainText('All-time total: 9.00 h');
  await page.locator('#command-input').fill('stop');await page.locator('#command-input').press('Enter');
  await expect(page.locator('#status-label')).toHaveText('Ready');
  expect(writes.filter(x=>x.path==='/api/start').map(x=>x.body)).toEqual([{seconds:18000,mode:'friendly'},{seconds:43200,mode:'max'},{seconds:9000,mode:'max'}]);
  expect(writes.every(x=>x.token==='fixture-token')).toBe(true);
  await page.locator('#command-input').fill('clear');await page.locator('#command-input').press('Enter');
  await expect(page.locator('#command-log')).toContainText('Your saved session history is unchanged');
  expect(writes).toHaveLength(6);expect(errors).toEqual([]);
});

test('invalid commands and failed writes never report success',async({page})=>{
  const f=await fixture(page);await page.locator('#command-launcher').click();
  for(const cmd of ['start 0','start -4','start 721','start NaN','rm -rf']){
    await page.locator('#command-input').fill(cmd);await page.locator('#command-input').press('Enter');
    await expect(page.locator('#command-input')).toHaveValue('');
    await expect(page.locator('#command-send')).toBeEnabled();
  }
  expect(f.writes).toHaveLength(0);f.deny();
  await page.locator('#command-input').fill('start 24');await page.locator('#command-input').press('Enter');
  await expect(page.locator('#command-log')).toContainText('A session is already active');
  await expect(page.locator('#command-log')).not.toContainText('Start accepted');
  await expect(page.locator('#status-label')).toHaveText('Ready');
});

test('all seven themes persist and have no horizontal overflow at 320px',async({page},testInfo)=>{
  const {errors}=await fixture(page);
  for(const theme of themes){
    await page.locator('#theme').selectOption(theme);await expect(page.locator('html')).toHaveAttribute('data-theme',theme);
    await page.locator('h1').click();await page.screenshot({path:testInfo.outputPath(`theme-${theme}.png`),fullPage:true,animations:'disabled'});
  }
  await page.reload();await expect(page.locator('#theme')).toHaveValue('atelier');
  await page.setViewportSize({width:320,height:720});
  for(const theme of themes){
    await page.locator('#theme').selectOption(theme);
    expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBe(true);
  }
  await page.locator('#command-launcher').click();await expect(page.locator('#command-panel')).toBeVisible();
  const r=await page.locator('#command-panel').boundingBox();expect(r.x).toBeGreaterThanOrEqual(0);expect(r.x+r.width).toBeLessThanOrEqual(320);
  await expect(page.locator('#command-input')).toBeInViewport();await page.keyboard.press('Escape');
  await expect(page.locator('#command-panel')).toBeHidden();expect(errors).toEqual([]);
});

test('tool windows drag, resize, reset and close without starting any session',async({page},testInfo)=>{
  const {writes,errors}=await fixture(page);
  await expect(page.locator('#neural-panel')).toBeHidden();await page.locator('#neural-launcher').click();
  await expect(page.locator('#neural-state')).toHaveText('12 FPS target');
  await page.locator('#command-launcher').click();await page.screenshot({path:testInfo.outputPath('optional-tools.png'),fullPage:true,animations:'disabled'});
  await page.locator('#command-panel .close-window').click();
  const panel=page.locator('#neural-panel'),start=await panel.boundingBox(),head=await page.locator('#neural-drag').boundingBox();
  await page.mouse.move(head.x+100,head.y+20);await page.mouse.down();await page.mouse.move(head.x+240,head.y-40,{steps:8});await page.mouse.up();
  await expect.poll(async()=>Math.round((await panel.boundingBox()).x)).toBeGreaterThan(Math.round(start.x)+100);
  const handle=panel.locator('.window-resize');await handle.focus();await page.keyboard.press('Shift+ArrowLeft');
  await expect.poll(async()=>Math.round((await panel.boundingBox()).width)).toBeLessThan(Math.round(start.width));
  await page.locator('#neural-fps').selectOption('24');await expect(page.locator('#neural-state')).toHaveText('24 FPS target');
  await panel.locator('.reset-window').click();await expect.poll(async()=>Math.round((await panel.boundingBox()).x)).toBe(18);
  await page.keyboard.press('Escape');await expect(panel).toBeHidden();await expect(page.locator('#neural-state')).toHaveText('Paused');
  await expect(page.locator('#neural-launcher')).toBeFocused();expect(writes).toHaveLength(0);expect(errors).toEqual([]);
});

test('simulation is explicitly labeled',async({page})=>{
  const f=await fixture(page);await expect(page.locator('#simulation-label')).toBeHidden();f.model.demo=true;
  await expect(page.locator('#simulation-label')).toHaveText('Simulation · no device work');await expect(page.locator('#simulation-label')).toBeVisible();
});

test('duration profiles support draft editing, ordering, persistence and authenticated starts',async({page})=>{
  const {writes,errors}=await fixture(page);
  const shortcuts=page.locator('#profiles .preset'),editor=page.locator('#profile-editor');
  await expect(shortcuts).toHaveCount(2);
  await expect(shortcuts.nth(0)).toHaveAccessibleName('Start 5 hours');
  await expect(shortcuts.nth(1)).toHaveAccessibleName('Start 12 hours');
  await page.locator('#manage-profiles').click();
  await expect(editor).toBeVisible();
  await page.getByLabel('Profile 1 name',{exact:true}).fill('Quick check');
  await page.getByLabel('Profile 1 hours',{exact:true}).fill('0');
  await page.getByLabel('Profile 1 minutes',{exact:true}).fill('15');
  await page.locator('#profile-add').click();
  await page.getByLabel('Profile 3 name',{exact:true}).fill('Overnight');
  await page.getByLabel('Profile 3 hours',{exact:true}).fill('8');
  await page.getByRole('button',{name:'Move profile 3 up',exact:true}).click();
  await page.getByRole('button',{name:'Remove profile 3',exact:true}).click();
  expect(writes).toHaveLength(0);
  await page.locator('#profile-save').click();
  await expect(editor).toBeHidden();
  await expect(shortcuts).toHaveCount(2);
  await expect(shortcuts.nth(0)).toHaveAccessibleName('Start Quick check (15 minutes)');
  await expect(shortcuts.nth(1)).toHaveAccessibleName('Start Overnight (8 hours)');
  await page.reload();
  await expect(shortcuts.nth(0)).toHaveAccessibleName('Start Quick check (15 minutes)');
  await page.locator('#run-mode').selectOption('max');
  await shortcuts.nth(0).click();
  await expect(page.locator('#target')).toHaveText('00:15:00');
  await expect(shortcuts.nth(1)).toBeDisabled();
  await page.locator('#manage-profiles').click();
  await page.getByLabel('Profile 1 minutes',{exact:true}).fill('30');
  await page.locator('#profile-save').click();
  await expect(page.locator('#target')).toHaveText('00:15:00');
  await page.locator('#stop').click();
  await expect(page.locator('#status-label')).toHaveText('Ready');
  await shortcuts.nth(0).click();
  await expect(page.locator('#target')).toHaveText('00:30:00');
  await page.locator('#stop').click();
  await expect(page.locator('#status-label')).toHaveText('Ready');
  expect(writes.filter(x=>x.path==='/api/start').map(x=>x.body)).toEqual([{seconds:900,mode:'max'},{seconds:1800,mode:'max'}]);
  expect(writes.every(x=>x.token==='fixture-token')).toBe(true);
  await page.locator('#manage-profiles').click();
  await page.locator('#profile-reset').click();
  await page.locator('#profile-cancel').click();
  await expect(shortcuts.nth(0)).toHaveAccessibleName('Start Quick check (30 minutes)');
  await page.locator('#manage-profiles').click();
  await page.locator('#profile-reset').click();
  await page.locator('#profile-save').click();
  await expect(shortcuts.nth(0)).toHaveAccessibleName('Start 5 hours');
  await expect(shortcuts.nth(1)).toHaveAccessibleName('Start 12 hours');
  expect(errors).toEqual([]);
});

test('profile editor validates bounds and recovers corrupt settings at small widths',async({page})=>{
  await page.addInitScript(()=>localStorage.setItem('sessions.profiles.v1','{"corrupt":true}'));
  const {writes,errors}=await fixture(page);
  await expect(page.locator('#profiles .preset')).toHaveCount(2);
  await page.setViewportSize({width:320,height:720});
  await page.locator('#manage-profiles').click();
  const h=page.getByLabel('Profile 1 hours',{exact:true}),m=page.getByLabel('Profile 1 minutes',{exact:true});
  for(const [hours,minutes] of [['0','0'],['720','1'],['1.5','0'],['1','60'],['','0']]){
    await h.fill(hours);await m.fill(minutes);await page.locator('#profile-save').click();
    await expect(page.locator('#profile-error')).toBeVisible();
    await expect(page.locator('#profile-editor')).toBeVisible();
  }
  await h.fill('720');await m.fill('0');
  await page.getByLabel('Profile 1 name',{exact:true}).fill('<script>alert(1)</script>');
  for(let i=2;i<12;i++)await page.locator('#profile-add').click();
  await expect(page.locator('#profile-add')).toBeDisabled();
  await expect(page.locator('#profile-count')).toHaveText('12 / 12');
  const dialog=page.locator('#profile-editor');
  const bounds=await dialog.boundingBox();expect(bounds.x).toBeGreaterThanOrEqual(0);expect(bounds.x+bounds.width).toBeLessThanOrEqual(320);
  await page.locator('#profile-save').click();
  await expect(dialog).toBeHidden();
  await expect(page.locator('#profiles .preset')).toHaveCount(12);
  await expect(page.locator('#profiles .preset').first()).toHaveAccessibleName('Start <script>alert(1)</script> (720 hours)');
  expect(await page.locator('#profiles script').count()).toBe(0);
  expect(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth)).toBe(true);
  expect(writes).toHaveLength(0);expect(errors).toEqual([]);
});
