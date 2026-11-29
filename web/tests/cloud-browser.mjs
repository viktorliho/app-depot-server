import assert from 'node:assert/strict'
import { chromium } from 'playwright-core'

const [origin, app] = process.argv.slice(2)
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
