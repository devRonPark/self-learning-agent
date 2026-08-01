import { Builder, By, until } from "selenium-webdriver"

const appPath = process.env.SELF_LEARNING_E2E_APP
if (!appPath) throw new Error("SELF_LEARNING_E2E_APP is required")

const serverUrl = process.env.SELF_LEARNING_E2E_DRIVER_URL ?? "http://127.0.0.1:4444"

async function launch() {
  return new Builder()
    .usingServer(serverUrl)
    .withCapabilities({
      browserName: "",
      "tauri:options": { application: appPath },
    })
    .build()
}

async function waitForText(driver, text) {
  return driver.wait(
    until.elementLocated(By.xpath(`//*[contains(normalize-space(), ${JSON.stringify(text)})]`)),
    15_000,
  )
}

async function connectAndStream(driver) {
  try {
    await driver.wait(
      until.elementLocated(By.xpath("//button[normalize-space()='ChatGPT 로그인']")),
      15_000,
    )
    await driver.findElement(By.xpath("//button[normalize-space()='ChatGPT 로그인']")).click()
    await waitForText(driver, "connected")

    const prompt = await driver.findElement(By.css("textarea[placeholder='Codex에 보낼 프롬프트']"))
    await prompt.sendKeys("mock e2e prompt")
    await driver.findElement(By.xpath("//button[normalize-space()='전송']")).click()
    await waitForText(driver, "mock streaming response")
  } catch (error) {
    console.error(await driver.getPageSource())
    throw error
  }
}

const first = await launch()
try {
  await connectAndStream(first)
} finally {
  await first.quit()
}

const restarted = await launch()
try {
  await waitForText(restarted, "connected")
  await restarted.findElement(By.xpath("//button[normalize-space()='로그아웃']")).click()
  await waitForText(restarted, "disconnected")
} finally {
  await restarted.quit()
}

console.log("Mock OAuth E2E passed: connect, streaming, restart restore, logout")
