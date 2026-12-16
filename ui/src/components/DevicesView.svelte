<script lang="ts">
  import { api } from '../lib/ipc';
  import { appStore } from '../lib/stores/app.svelte';
  import { settingsStore } from '../lib/stores/settings.svelte';
  import { toasts } from '../lib/stores/toasts.svelte';
  import DeviceCard from './DeviceCard.svelte';
  import WifiQrCard from './WifiQrCard.svelte';

  let isEmpty = $derived(appStore.devices.length === 0);

  async function reconnectRecent(serial: string, model: string) {
    const [ip, port] = serial.split(':');
    const res = await api.connectWifi(ip, port || '5555');
    if (res?.ok) {
      toasts.show(`${model || serial} · Wi-Fi OK`, 'success');
      await appStore.refreshDevices();
    } else {
      toasts.show(res?.error || res?.message || settingsStore.tr('errUnexpected'), 'error');
    }
  }
</script>

<section class="view" class:is-empty={isEmpty} id="viewDevices">
  <div class="head">
    <div>
      <h1>{settingsStore.tr('devicesTitle')}</h1>
      <p class="sub">
        {isEmpty ? settingsStore.tr('devicesSubEmpty') : settingsStore.tr('devicesSubReady')}
      </p>
    </div>
    <div class="head-actions list">
      {#if appStore.activeSessionCount >= 2}
        <button type="button" class="btn btn-danger" onclick={() => appStore.stopAllSessions()}>
          <svg class="ico"><use href="#i-stop"/></svg>{settingsStore.tr('stopAll')}
        </button>
      {/if}
      <button type="button" class="btn" onclick={() => appStore.openWifiModal()}>
        <svg class="ico"><use href="#i-qr"/></svg>{settingsStore.tr('connectWifiBtn')}
      </button>
    </div>
  </div>

  {#if !isEmpty}
    <div class="grid" id="devicesList">
      {#each appStore.devices as dev (dev.serial)}
        <DeviceCard {dev} />
      {/each}
    </div>
  {:else}
    <div class="connect-hub" id="devicesEmpty">
      <div class="connect-grid">
        <div>
          <WifiQrCard showManual={false} />
        </div>

        <div class="card connect-usb">
          <div class="connect-usb-head">
            <div class="tile"><svg class="ico"><use href="#i-usb"/></svg></div>
            <div>
              <h3>{settingsStore.tr('usbTitle')}</h3>
              <p class="hint">{settingsStore.tr('usbSub')}</p>
            </div>
          </div>
          <ol class="usb-steps">
            <li>{settingsStore.tr('usbStep1')} <b>{settingsStore.tr('usbStep1Bold')}</b> {settingsStore.tr('usbStep1Rest')}</li>
            <li>{settingsStore.tr('usbStep2')} <b>{settingsStore.tr('usbStep2Bold')}</b> {settingsStore.tr('usbStep2Rest')}</li>
          </ol>
          <div class="connect-usb-actions">
            <button type="button" class="btn" onclick={() => appStore.refreshDevices()}>
              <svg class="ico"><use href="#i-refresh"/></svg>{settingsStore.tr('scanDevices')}
            </button>
            <button type="button" class="btn btn-ghost" onclick={() => appStore.openDiagnostics()}>
              <svg class="ico"><use href="#i-diag"/></svg>{settingsStore.tr('troubleshoot')}
            </button>
          </div>
        </div>
      </div>

      <WifiQrCard showQr={false} showManual={true} />
    </div>
  {/if}

  {#if appStore.offlineRecents.length > 0}
    <div class="recents-block">
      <div class="section-label">{settingsStore.tr('recentsTitle')}</div>
      <div class="recents">
        {#each appStore.offlineRecents as item (item.serial)}
          <div class="recent-item">
            <svg class="ico"><use href="#i-wifi"/></svg>
            <b>{item.model || item.serial}</b>
            <span class="mono">{item.serial}</span>
            <button
              type="button"
              class="btn btn-reconnect"
              onclick={() => reconnectRecent(item.serial, item.model)}
            >
              {settingsStore.tr('reconnectBtn')}
            </button>
          </div>
        {/each}
      </div>
    </div>
  {/if}
</section>
