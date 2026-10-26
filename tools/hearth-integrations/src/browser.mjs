import { checkAction, checkOrigins, checkRequest, checkSelector, bind, navigationUrl, LIMITS, validateData, checkPlan } from './guardian.mjs';
import { IntegrationError, fail, cancelled, diagnostic } from './errors.mjs';

export class BrowserSession {
  constructor(origins, { executablePath = process.env.HEARTH_BROWSER_EXECUTABLE, signal, timeout = LIMITS.timeout } = {}) {
    this.origins = [...checkOrigins(origins)];
    this.executablePath = executablePath;
    this.signal = signal;
    if (!Number.isSafeInteger(timeout) || timeout < 1 || timeout > LIMITS.timeout) fail('INPUT_INVALID', 'Browser timeout must be between 1 and 10000 milliseconds');
    this.timeout = timeout;
    this.violations = [];
    this.requestCount = 0;
    this.closed = false;
    this.dispatched = false;
    this.pending = new Set();
  }
  async start() {
    cancelled(this.signal);
    if (this.closed) fail('SESSION_CLOSED', 'Browser session is closed');
    if (!this.starting) this.starting = this.#launch();
    await this.starting;
    cancelled(this.signal);
    return this;
  }
  async #launch() {
    try {
      const { chromium } = await import('playwright');
      this.browser = await chromium.launch({ headless: true, executablePath: this.executablePath, timeout: LIMITS.totalTimeout, handleSIGINT: false, handleSIGTERM: false });
      cancelled(this.signal);
      this.context = await this.browser.newContext({ serviceWorkers: 'block', acceptDownloads: false });
      await this.context.route('**/*', route => this.#own(this.#route(route)));
      await this.context.routeWebSocket('**/*', socket => {
        this.#violation(new IntegrationError('WEBSOCKET_DENIED', 'WebSockets are unsupported'));
        this.#own(socket.close().catch(() => {}));
      });
      this.page = await this.context.newPage();
      this.page.setDefaultTimeout(this.timeout);
      this.page.setDefaultNavigationTimeout(this.timeout);
      this.context.on('page', page => {
        if (page !== this.page) {
          this.#violation(new IntegrationError('POPUP_DENIED', 'Additional pages are unsupported'));
          this.#own(page.close().catch(() => {}));
        }
      });
      this.page.on('download', download => { this.#violation(new IntegrationError('DOWNLOAD_DENIED', 'Downloads are unsupported')); this.#own(download.cancel().catch(() => {})); });
      this.abortListener = () => { void this.close(); };
      this.signal?.addEventListener('abort', this.abortListener, { once: true });
      cancelled(this.signal);
    } catch (error) {
      await this.browser?.close().catch(() => {});
      if (this.signal?.aborted) fail('CANCELLED', 'Browser startup cancelled', { possiblyDispatched: false });
      if (error instanceof IntegrationError) throw error;
      fail('BROWSER_UNAVAILABLE', 'Cannot launch installed browser; no browser is downloaded automatically', { reason: String(error.message).slice(0, 1500), possiblyDispatched: false });
    }
  }
  #own(promise) {
    this.pending.add(promise);
    promise.then(() => this.pending.delete(promise), () => this.pending.delete(promise));
    return promise;
  }
  #violation(error) {
    if (this.violations.length < 10) this.violations.push(diagnostic(error));
  }
  async #route(route) {
    try {
      cancelled(this.signal);
      const request = route.request();
      checkRequest(request.url(), request.method(), this.origins);
      if (++this.requestCount > 64) fail('REQUEST_LIMIT', 'Browser session exceeded 64 HTTP requests');
      // Never continue a request: Playwright routing does not intercept every redirect hop.
      // Fetch without following redirects, then deliver only a nonredirect response.
      const response = await route.fetch({ maxRedirects: 0, maxRetries: 0, timeout: this.timeout });
      if (response.status() >= 300 && response.status() < 400) fail('REDIRECT_DENIED', 'Redirect responses are unsupported', { status: response.status() });
      await route.fulfill({ response });
    } catch (error) {
      this.#violation(error instanceof IntegrationError ? error : new IntegrationError('NETWORK_FAILURE', String(error.message).slice(0, 500)));
      await route.abort('blockedbyclient').catch(() => {});
    }
  }
  assertHealthy() {
    cancelled(this.signal);
    if (this.violations.length) fail('NETWORK_DENIED', 'Browser request policy blocked an unsupported request', { violations: this.violations, possiblyDispatched: this.dispatched });
    if (this.page?.url() !== 'about:blank') checkRequest(this.page.url(), 'GET', this.origins);
  }
  selector(spec) {
    checkSelector(spec);
    return Object.hasOwn(spec, 'testId') ? this.page.getByTestId(spec.testId) : this.page.getByRole(spec.role, { name: spec.name, exact: true });
  }
  async #action(work) {
    await this.start();
    this.assertHealthy();
    try {
      this.dispatched = true;
      const result = await work();
      this.assertHealthy();
      return result;
    } catch (error) {
      this.assertHealthy();
      if (error instanceof IntegrationError) throw error;
      fail('BROWSER_ACTION_FAILED', 'Browser action failed; selector or page may have changed', { reason: String(error.message).slice(0, 1200), url: this.page?.url(), possiblyDispatched: true });
    }
  }
  async #settle() {
    await this.page.waitForLoadState('networkidle', { timeout: this.timeout });
    this.assertHealthy();
  }
  async open(url) {
    checkRequest(url, 'GET', this.origins);
    return this.#action(async () => { await this.page.goto(url, { waitUntil: 'domcontentloaded' }); await this.#settle(); return { url: this.page.url() }; });
  }
  async fill(selector, value) {
    checkSelector(selector);
    if (typeof value !== 'string' || value.length > LIMITS.inputChars) fail('INPUT_INVALID', 'Fill value must be a bounded string');
    return this.#action(async () => { await this.selector(selector).fill(value); await this.#settle(); return { filled: true }; });
  }
  async click(selector) {
    checkSelector(selector);
    return this.#action(async () => { await this.selector(selector).click(); await this.#settle(); return { clicked: true }; });
  }
  async snapshot() {
    return this.#action(async () => {
      const snapshot = await this.page.locator('body').ariaSnapshot({ timeout: this.timeout });
      return { url: this.page.url(), snapshot: snapshot.slice(0, 16000), truncated: snapshot.length > 16000 };
    });
  }
  async extract(action) {
    return this.#action(async () => {
      const locator = this.selector(action.selector);
      const emptyLocator = action.emptySelector ? this.selector(action.emptySelector).filter({ visible: true }) : undefined;
      const readiness = emptyLocator ? locator.or(emptyLocator) : locator;
      await readiness.first().waitFor({ state: 'attached', timeout: this.timeout });
      const count = await locator.count();
      const emptyCount = emptyLocator ? await emptyLocator.count() : 0;
      if (emptyCount > 1) fail('SELECTOR_AMBIGUOUS', 'Empty-state extraction requires exactly one visible marker', { count: emptyCount, selector: action.emptySelector, possiblyDispatched: true });
      if (emptyCount === 1) {
        if (count !== 0) fail('EMPTY_STATE_CONFLICT', 'Result matches and visible empty-state marker disagree', { count, field: action.field, possiblyDispatched: true });
        return [];
      }
      if (count === 0) fail('SELECTOR_MISSING', 'No result matches or inspected visible empty state remain', { selector: action.selector, possiblyDispatched: true });
      if (!action.maxItems && count !== 1) fail('SELECTOR_AMBIGUOUS', 'Scalar extraction requires exactly one match', { count, selector: action.selector, possiblyDispatched: true });
      const values = [];
      for (let index = 0; index < Math.min(count, action.maxItems ?? 1); index++) {
        const value = (await locator.nth(index).innerText({ timeout: this.timeout })).trim();
        if (value.length > action.maxChars) fail('OUTPUT_BOUND', 'Extracted text exceeds approved bound', { field: action.field, maxChars: action.maxChars, possiblyDispatched: true });
        values.push(value);
      }
      return action.maxItems ? values : values[0];
    });
  }
  async close() {
    if (this.closing) return this.closing;
    this.closed = true;
    this.signal?.removeEventListener('abort', this.abortListener);
    this.closing = (async () => {
      await this.starting?.catch(() => {});
      await this.context?.close().catch(() => {});
      await this.browser?.close().catch(() => {});
      await Promise.allSettled([...this.pending]);
    })();
    return this.closing;
  }
}

export async function executePlan(plan, input, options = {}) {
  checkPlan(plan); validateData(plan.inputSchema, input);
  const controller = new AbortController();
  const forward = () => controller.abort();
  options.signal?.addEventListener('abort', forward, { once: true });
  if (options.signal?.aborted) controller.abort();
  const deadline = setTimeout(() => controller.abort(), LIMITS.totalTimeout);
  const session = new BrowserSession(plan.origins, { ...options, signal: controller.signal });
  const output = {};
  let actionIndex = -1;
  try {
    for (const action of plan.actions) {
      actionIndex++;
      cancelled(controller.signal); checkAction(action, plan);
      if (action.kind === 'navigate') await session.open(navigationUrl(action.url, input, plan.origins));
      else if (action.kind === 'fill') await session.fill(action.selector, bind(action.value, input));
      else if (action.kind === 'click') await session.click(action.selector);
      else output[action.field] = await session.extract(action);
    }
    session.assertHealthy();
    return validateData(plan.outputSchema, output, 'OUTPUT_INVALID');
  } catch (error) {
    const details = { ...diagnostic(error).details, actionIndex, possiblyDispatched: session.dispatched };
    throw new IntegrationError(controller.signal.aborted ? 'CANCELLED' : error.code ?? 'RUNTIME_FAILED', error.message, details);
  } finally {
    clearTimeout(deadline);
    options.signal?.removeEventListener('abort', forward);
    await session.close();
  }
}
