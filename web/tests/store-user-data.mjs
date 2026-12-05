import { chromium } from 'playwright-core'
import assert from 'node:assert/strict'

const [server, app] = process.argv.slice(2)
const browser = await chromium.launch({
  executablePath: process.env.APP_DEPOT_BROWSER_BINARY || '/usr/bin/google-chrome',
  args: ['--no-sandbox'],
})
try {
  const page = await browser.newPage()
  await page.goto(server)
  await page.getByLabel('Username').fill('admin')
  await page.getByLabel('Password', { exact: true }).fill(process.env.STORE_FIXTURE_PASSWORD)
  await page.getByRole('button', { name: 'Sign in' }).click()
  await page.getByRole('link', { name: 'Store', exact: true }).click()
  const refreshed = page.waitForResponse(r => r.url().endsWith('/admin/store/refresh') && r.ok())
  await page.getByRole('button', { name: 'Refresh catalog' }).click()
  await refreshed
  await page.getByRole('button', { name: 'My Store Apps' }).click()
  await page.locator('a[href="/apps/' + app + '"]').click()
  await page.getByRole('link', { name: 'User Data', exact: true }).click()
  await page.getByText('Compare current and proposed scope').click()
  const scopes = page.locator('details[open] pre')
  const locations = text => JSON.parse(text).groups[0].sources[0].locations
  assert.equal(locations(await scopes.nth(0).innerText()).windows, undefined)
  assert.deepEqual(locations(await scopes.nth(1).innerText()).windows, { root: 'install', path: 'Save' })
  page.once('dialog', dialog => dialog.accept())
  const adopted = page.waitForResponse(r => r.url().endsWith('/admin/store/demo/user-data') && r.request().method() === 'POST' && r.ok())
  await page.getByRole('button', { name: 'Apply Store template' }).click()
  await adopted
  await page.reload()
  await page.getByText('Revised label · progress').click()
  await page.getByLabel('Windows application', { exact: true }).waitFor()
  assert.equal(await page.getByLabel('Windows application', { exact: true }).isChecked(), true)
} finally {
  await browser.close()
}
