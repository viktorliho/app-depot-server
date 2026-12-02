import assert from 'node:assert/strict'
import { chromium } from 'playwright-core'

const [origin, app, release] = process.argv.slice(2)
const browser = await chromium.launch({executablePath: process.env.CLOUD_CHROMIUM || '/usr/bin/google-chrome', args: ['--no-sandbox']})
try {
  for (const [user, path, heading] of [['alice','/cloud-saves','Cloud Saves'], ['root','/apps/'+app+'/user-data','User Data']]) {
    const page = await browser.newPage()
    await page.goto(origin)
    await page.getByLabel('Username').fill(user)
    await page.getByLabel('Password',{exact:true}).fill(process.env.CLOUD_FIXTURE_PASSWORD)
    await page.getByRole('button',{name:'Sign in'}).click()
    await page.getByRole('heading',{name:'My Library'}).waitFor()
    await page.goto(origin+path)
    await page.getByRole('heading',{name:heading,exact:true}).waitFor()
    if(user==='alice') {
      await page.getByLabel('Application build').selectOption(release)
      await page.getByRole('heading',{name:'Campaign',exact:true}).waitFor()
      const personal=page.getByLabel('Use Cloud Saves for this application')
      await personal.click()
      await page.getByText('Disabled by you',{exact:true}).first().waitFor()
      await personal.click()
      await page.getByText('Scope review required',{exact:true}).waitFor()
      await page.getByRole('button',{name:'Files',exact:true}).first().click()
      await page.getByRole('button',{name:'Delete cloud history'}).first().waitFor()
    } else {
      const policy=page.getByLabel('Allow synchronization for this application')
      for(let i=0;i<2;i++) {
        const updated=page.waitForResponse(r=>r.url().endsWith('/policy')&&r.request().method()==='PUT'&&r.status()===200)
        await policy.click()
        await updated
        await page.waitForFunction(expected=>document.querySelector('input[type=checkbox]').checked===expected,i===1)
      }
      await page.getByText('Campaign · progress',{exact:true}).click()
      await page.getByLabel('Relative path').first().waitFor()
      await page.getByRole('button',{name:'Add group',exact:true}).click()
      await page.getByText('Game progress · progress',{exact:true}).click()
      const group=page.locator('details').filter({has:page.getByText('Game progress · progress',{exact:true})}).last()
      await group.getByLabel('Group identifier').fill('doom-progress')
      await group.getByLabel('Binding identifier').fill('proton-linux64')
      await group.getByLabel('Compatible format').fill('doom-2715')
      await group.getByLabel('Build platform').selectOption('windows/x86_64')
      await group.getByLabel('Host platform').selectOption('linux/x86_64')
      await group.getByLabel('Execution runtime').selectOption('proton')
      await group.getByLabel('Portable root').selectOption('winSavedGames')
      await group.getByLabel('Relative path').fill('Nightdive Studios/DOOM/saves')
      await group.getByLabel('Exact release version (optional)').fill('2715')
      const saved=page.waitForResponse(r=>r.url().endsWith('/declarations')&&r.request().method()==='PUT'&&r.status()===200)
      await page.getByRole('button',{name:'Validate and save'}).click()
      await saved
      await page.reload()
      await page.getByText('Game progress · progress',{exact:true}).click()
      assert.equal(await page.getByLabel('Portable root').last().inputValue(),'winSavedGames')

    }
    for(const width of [1280,390]) {
      await page.setViewportSize({width,height:900})
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth))
      if(process.env.CLOUD_SCREENSHOTS) await page.screenshot({path:process.env.CLOUD_SCREENSHOTS+'/'+user+'-'+width+'.png',fullPage:true})
    }
    if(user==='root') {
      await page.goto(origin+'/admin/settings')
      await page.getByLabel('Allow synchronization on this server').waitFor()
    }
    await page.close()
  }
} finally { await browser.close() }
