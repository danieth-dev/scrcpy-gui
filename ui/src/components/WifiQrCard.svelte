<script lang="ts">
  import { parseHostPort } from '../lib/format';
  import { api } from '../lib/ipc';
  import { appStore } from '../lib/stores/app.svelte';
  import { settingsStore } from '../lib/stores/settings.svelte';
  import { toasts } from '../lib/stores/toasts.svelte';

  let { showQr = true, showManual = true }: { showQr?: boolean; showManual?: boolean } = $props();

  let pairEndpoint = $state('');
  let pairCode = $state('');
  let connectEndpoint = $state('');
  let pairing = $state(false);
  let connecting = $state(false);

  async function onPair() {
    const parsed = parseHostPort(pairEndpoint);
    const code = pairCode.trim().replace(/\s+/g, '');
    if (!parsed || code.length !== 6) {
      toasts.show(
        settingsStore.lang === 'en'
          ? 'Enter IP:port and the 6-digit pairing code'
          : 'Introduce IP:puerto y el código de 6 dígitos',
        'warn'
      );
      return;
    }
    pairing = true;
    const res = await api.pairWifi(parsed.host, parsed.port, code);
    pairing = false;
    if (res?.ok) {
      toasts.show(res.message || 'OK', 'success');
      pairCode = '';
      await appStore.refreshDevices();
    } else {
      toasts.show(res?.error || res?.message || settingsStore.tr('errUnexpected'), 'error');
    }
  }

  async function onConnect() {
    const parsed = parseHostPort(connectEndpoint, '5555');
    if (!parsed) {
      toasts.show(
        settingsStore.lang === 'en' ? 'Enter a valid IP:port' : 'Introduce una IP:puerto válida',
        'warn'
      );
      return;
    }
    connecting = true;
    const res = await api.connectWifi(parsed.host, parsed.port);
    connecting = false;
    if (res?.ok) {
      toasts.show(res.message || 'Wi-Fi OK', 'success');
      appStore.closeWifiModal();
      await appStore.refreshDevices();
    } else {
      toasts.show(res?.error || res?.message || settingsStore.tr('errUnexpected'), 'error');
    }
  }

  async function connectDiscovered(host: string, port: string) {
    const res = await api.connectWifi(host, port);
    if (res?.ok) {
      toasts.show(res.message || 'Wi-Fi OK', 'success');
      appStore.closeWifiModal();
      await appStore.refreshDevices();
    } else {
      toasts.show(res?.error || res?.message || settingsStore.tr('errUnexpected'), 'error');
    }
  }
</script>

{#if showQr}
<div class="card hero qr-card">
  <div class="qr-frame">
    {#if appStore.qrDataUrl && !appStore.qrLoading}
      <img src={appStore.qrDataUrl} width="168" height="168" alt={settingsStore.tr('qrAlt')}>
    {:else}
      <span class="qr-placeholder">{settingsStore.tr('qrLoading')}</span>
    {/if}
  </div>
  <div class="grow">
    <h3>{settingsStore.tr('qrTitle')} <span class="badge">{settingsStore.tr('qrBadge')}</span></h3>
    <p class="desc">
      {settingsStore.tr('qrDescPrefix')} <b>{settingsStore.tr('qrDescPath')}</b> {settingsStore.tr('qrDescSuffix')}
    </p>
    <div class="qr-status-row">
      <div class="pill" role="status" data-state={appStore.qrPillState}>
        <span class="led"></span><span>{appStore.qrStatusText || settingsStore.tr('qrWaiting')}</span>
      </div>
      <button type="button" class="btn btn-ghost" onclick={() => appStore.startQr(true)}>
        <svg class="ico"><use href="#i-refresh"/></svg>{settingsStore.tr('qrRefresh')}
      </button>
    </div>
    <p class="hint" style="margin-top:var(--s3)">{settingsStore.tr('qrHint')}</p>
  </div>
</div>
{/if}

{#if showManual}
  <details class="manual-wifi">
    <summary>{settingsStore.tr('manualWifiSummary')}</summary>
    <div class="manual-wifi-body">
      {#if appStore.unconnectedDiscoveredWifi.length > 0}
        <div class="discovered-wifi">
          <div class="section-label">{settingsStore.tr('discoveredWifiTitle')}</div>
          <div class="recents">
            {#each appStore.unconnectedDiscoveredWifi as svc (svc.endpoint)}
              <div class="recent-item">
                <svg class="ico"><use href="#i-wifi"/></svg>
                <b>{svc.name}</b>
                <span class="mono">{svc.endpoint}</span>
                <button
                  type="button"
                  class="btn btn-primary btn-reconnect"
                  onclick={() => connectDiscovered(svc.host, svc.port)}
                >
                  {settingsStore.tr('connectBtn')}
                </button>
              </div>
            {/each}
          </div>
        </div>
      {/if}

      <div class="manual-grid">
        <div class="manual-box">
          <b>{settingsStore.tr('manualPairTitle')}</b>
          <div class="inline">
            <input
              type="text"
              class="field mono"
              placeholder={settingsStore.tr('manualPairPlaceholderIp')}
              bind:value={pairEndpoint}
            >
            <input
              type="text"
              class="field mono"
              placeholder={settingsStore.tr('manualPairPlaceholderCode')}
              maxlength="6"
              style="max-width:140px"
              bind:value={pairCode}
            >
            <button type="button" class="btn" disabled={pairing} onclick={onPair}>
              {settingsStore.tr('manualPairBtn')}
            </button>
          </div>
        </div>
        <div class="manual-box">
          <b>{settingsStore.tr('manualConnectTitle')}</b>
          <div class="inline">
            <input
              type="text"
              class="field mono"
              placeholder={settingsStore.tr('manualConnectPlaceholder')}
              bind:value={connectEndpoint}
            >
            <button type="button" class="btn btn-primary" disabled={connecting} onclick={onConnect}>
              <svg class="ico"><use href="#i-plug"/></svg>{settingsStore.tr('connectBtn')}
            </button>
          </div>
        </div>
      </div>
    </div>
  </details>
{/if}
