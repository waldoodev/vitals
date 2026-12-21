// From the repo root, after cargo build --release. Requires Playwright,
// its Chromium browser, and ffmpeg on PATH. Only synthetic jobs are used.
const { chromium } = require('playwright-core')
const { execFileSync } = require('node:child_process')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { pathToFileURL } = require('node:url')

const exe = path.resolve('target', 'release', process.platform === 'win32' ? 'vitals.exe' : 'vitals')
const ffmpeg = process.env.FFMPEG || 'ffmpeg'
const step = 250
const analysis = 'JJJJJJ'
const clips = {
  demo: [['', 3], ['J', 2], ['Jp', 4], ['Jp2', 3], [analysis, 3], ['L', 2], ['', 1]],
  savings: [[analysis, 2], [analysis + 'b', 4], [analysis + 'bL', 2], [analysis + 'bLL', 3], [analysis, 1]],
  timeouts: [['J', 2], ['J\\n', 5], ['K', 2], ['KiLLLLL', 4], ['K', 1]],
}

async function record(page, clip, scenes, dir) {
  let index = 0
  let seconds = 0
  for (const [keys, duration] of scenes) {
    const source = path.join(dir, clip + '.html')
    const frames = duration * 1000 / step
    execFileSync(exe, [
      'snapshot', '--demo', '--width', '116', '--height', clip === 'timeouts' ? '32' : '24',
      '--at', String(1797641320 + seconds), '--keys=' + keys, '--html', source,
      '--frames', String(frames), '--step', String(step),
    ], { windowsHide: true })
    for (let count = 0; count < frames; count++) {
      const file = path.join(dir, clip + '-' + String(count).padStart(3, '0') + '.html')
      await page.goto(pathToFileURL(file).href)
      await page.addStyleTag({ content: 'pre {width:max-content; padding:16px!important; line-height:18px!important;}' })
      const shot = await page.locator('pre').screenshot()
      if (clip === 'demo' && index === 0) fs.writeFileSync(path.join(__dirname, 'sessions.png'), shot)
      fs.writeFileSync(path.join(dir, clip + String(index++).padStart(4, '0') + '.png'), shot)
    }
    seconds += duration
  }
  execFileSync(ffmpeg, [
    '-v', 'error', '-threads', '1', '-framerate', String(1000 / step),
    '-i', path.join(dir, clip + '%04d.png'), '-filter_complex_threads', '1',
    '-filter_complex', 'split[a][b];[a]palettegen[p];[b][p]paletteuse=dither=none:diff_mode=rectangle',
    '-loop', '0', '-y', path.join(__dirname, clip + '.gif'),
  ], { windowsHide: true })
  console.log(clip, index, 'frames')
}

async function main() {
  const browser = await chromium.launch({ headless: true })
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'vitals-frames-'))
  try {
    const page = await browser.newPage({ viewport: { width: 1400, height: 900 } })
    for (const [clip, scenes] of Object.entries(clips)) await record(page, clip, scenes, dir)
  } finally {
    await browser.close()
    // Only the files created in this run's private temporary directory.
    for (const name of fs.readdirSync(dir)) fs.unlinkSync(path.join(dir, name))
    fs.rmdirSync(dir)
  }
}
main().catch(error => { console.error(error); process.exitCode = 1 })
