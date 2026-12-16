<script lang="ts">
  import { deviceStableKey } from '../lib/format';
  import { appStore } from '../lib/stores/app.svelte';
  import { settingsStore } from '../lib/stores/settings.svelte';
  import { toasts } from '../lib/stores/toasts.svelte';
  import WifiQrCard from './WifiQrCard.svelte';

  let deviceDlg = $state<HTMLDialogElement | null>(null);
  let wifiDlg = $state<HTMLDialogElement | null>(null);
  let shortcutsDlg = $state<HTMLDialogElement | null>(null);
  let diagDlg = $state<HTMLDialogElement | null>(null);
  let confirmDlg = $state<HTMLDialogElement | null>(null);

  function syncDialog(dlg: HTMLDialogElement | null, open: boolean) {
    if (!dlg) return;
    if (open && !dlg.open) dlg.showModal();
    else if (!open && dlg.open) dlg.close();
  }

  $effect(() => syncDialog(deviceDlg, Boolean(appStore.deviceModalDev)));
  $effect(() => syncDialog(wifiDlg, appStore.wifiModalOpen));
  $effect(() => syncDialog(shortcutsDlg, appStore.shortcutsModalOpen));
  $effect(() => syncDialog(diagDlg, appStore.diagModalOpen));
  $effect(() => syncDialog(confirmDlg, appStore.confirmState.open));

  let dev = $derived(appStore.deviceModalDev);
  let vcamHere = $derived(Boolean(dev && appStore.vcam.running && appStore.vcam.serial === dev.serial));
  let camWinHere = $derived(
    Boolean(dev && ((vcamHere && appStore.vcam.showWindow) || appStore.sessions[dev.serial]?.mode === 'camera'))
  );
  let vcamHeadlessHere = $derived(Boolean(vcamHere && !appStore.vcam.showWindow));
  let modalShowEnableWifi = $derived.by(() => {
    if (!dev || dev.isWifi || (dev.state && dev.state !== 'device')) return false;
    const key = deviceStableKey(dev);
    return !appStore.devices.some(
      (o) => o.isWifi && (!o.state || o.state === 'device') && deviceStableKey(o) === key
    );
  });

  async function copyDiagSummary() {
    const text = appStore.diagResult?.summary;
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      toasts.show(settingsStore.tr('toastDiagCopied'), 'success');
    } catch {
      toasts.show(settingsStore.tr('toastDiagCopyErr'), 'warn');
    }
  }
</script>

<!-- Modal: Dispositivo -->
<dialog
  class="modal"
  bind:this={deviceDlg}
  onclose={() => { appStore.deviceModalDev = null; }}
  onclick={(e) => { if (e.target === deviceDlg) appStore.deviceModalDev = null; }}
>
  {#if dev}
    <div class="modal-head">
      <h2>{`${dev.brand || ''} ${dev.model || settingsStore.tr('modalDeviceFallback')}`.trim()}</h2>
      <button type="button" class="btn btn-icon btn-ghost" aria-label={settingsStore.tr('winClose')} onclick={() => { appStore.deviceModalDev = null; }}>
        <svg class="ico"><use href="#i-x"/></svg>
      </button>
    </div>

    <div style="display:flex;align-items:center;gap:var(--s3);margin:var(--s2) 0">
      <div class="thumb"><svg class="ico"><use href="#i-phone"/></svg></div>
      <div>
        <b style="font-size:14px">{dev.model || dev.serial}</b>
        <p class="mono" style="color:var(--text-3);margin-top:2px">{dev.serial}</p>
      </div>
    </div>

    <div class="meta" style="margin-bottom:var(--s3)">
      <span class="chip">
        <svg class="ico"><use href={dev.isWifi ? '#i-wifi' : '#i-usb'}/></svg>{dev.isWifi ? 'Wi-Fi' : 'USB'}
      </span>
      {#if dev.androidVersion}
        <span class="chip">Android {dev.androidVersion}</span>
      {/if}
      {#if dev.batteryLevel}
        <span class="chip">{settingsStore.tr('batteryLabel', { level: dev.batteryLevel })}</span>
      {/if}
    </div>

    <div class="stack">
      <button type="button" class="btn btn-primary" onclick={() => { const s = dev.serial; appStore.deviceModalDev = null; appStore.launchSession(s, 'mirror'); }}>
        <svg class="ico"><use href="#i-monitor"/></svg>{settingsStore.tr('modalScreenMirror')}
      </button>
      <button type="button" class="btn" onclick={() => { const s = dev.serial; appStore.deviceModalDev = null; appStore.toggleCameraWindow(s); }}>
        <svg class="ico"><use href="#i-camera"/></svg>
        {camWinHere
          ? settingsStore.tr('modalCamWinStop')
          : appStore.vcam.isDriverInstalled
            ? settingsStore.tr('modalCamWinPlusVcam')
            : settingsStore.tr('modalCamWinOnly')}
      </button>
      <button type="button" class="btn" onclick={() => { const s = dev.serial; appStore.deviceModalDev = null; appStore.toggleVirtualCam(s); }}>
        <svg class="ico"><use href="#i-vcam"/></svg>
        {vcamHeadlessHere ? settingsStore.tr('modalVcamStop') : settingsStore.tr('modalVcamOnly')}
      </button>
      <button type="button" class="btn" onclick={() => { const s = dev.serial; appStore.deviceModalDev = null; appStore.handleScreenTool(s, 'screenshot'); }}>
        <svg class="ico"><use href="#i-screenshot"/></svg>{settingsStore.tr('modalScreenshot')}
      </button>
      <button type="button" class="btn" onclick={() => { const s = dev.serial; appStore.deviceModalDev = null; appStore.handleScreenTool(s, 'sendfile'); }}>
        <svg class="ico"><use href="#i-upload"/></svg>{settingsStore.tr('modalSendFile')}
      </button>
      {#if modalShowEnableWifi}
        <button type="button" class="btn" onclick={() => { const d = dev; appStore.deviceModalDev = null; appStore.enableWifiForDevice(d); }}>
          <svg class="ico"><use href="#i-wifi"/></svg>{settingsStore.tr('modalEnableWifi')}
        </button>
      {/if}
      <button type="button" class="btn btn-danger" onclick={() => { const s = dev.serial; appStore.deviceModalDev = null; appStore.disconnectDevice(s); }}>
        <svg class="ico"><use href="#i-unplug"/></svg>{settingsStore.tr('modalDisconnect')}
      </button>
    </div>
  {/if}
</dialog>

<!-- Modal: Conectar otro teléfono por Wi-Fi -->
<dialog
  class="modal modal-wide"
  bind:this={wifiDlg}
  onclose={() => appStore.closeWifiModal()}
  onclick={(e) => { if (e.target === wifiDlg) appStore.closeWifiModal(); }}
>
  <div class="modal-head">
    <h2>{settingsStore.tr('wifiModalTitle')}</h2>
    <button type="button" class="btn btn-icon btn-ghost" aria-label={settingsStore.tr('winClose')} onclick={() => appStore.closeWifiModal()}>
      <svg class="ico"><use href="#i-x"/></svg>
    </button>
  </div>
  <div class="stack">
    <WifiQrCard showManual={true} />
  </div>
</dialog>

<!-- Modal: Atajos -->
<dialog
  class="modal"
  bind:this={shortcutsDlg}
  onclose={() => { appStore.shortcutsModalOpen = false; }}
  onclick={(e) => { if (e.target === shortcutsDlg) appStore.shortcutsModalOpen = false; }}
>
  <div class="modal-head">
    <h2>{settingsStore.tr('shortcutsTitle')}</h2>
    <button type="button" class="btn btn-icon btn-ghost" aria-label={settingsStore.tr('winClose')} onclick={() => { appStore.shortcutsModalOpen = false; }}>
      <svg class="ico"><use href="#i-x"/></svg>
    </button>
  </div>
  <p class="desc" style="margin-bottom:var(--s3)">{settingsStore.tr('shortcutsDesc')}</p>
  <div class="shortcuts-list">
    <div class="shortcut-row"><span>{settingsStore.lang === 'en' ? 'Fullscreen' : 'Pantalla completa'}</span><kbd>Alt + F</kbd></div>
    <div class="shortcut-row"><span>{settingsStore.lang === 'en' ? 'Home button' : 'Botón Inicio (Home)'}</span><kbd>Alt + H</kbd></div>
    <div class="shortcut-row"><span>{settingsStore.lang === 'en' ? 'Back (or right-click)' : 'Botón Atrás (o clic derecho)'}</span><kbd>Alt + B</kbd></div>
    <div class="shortcut-row"><span>{settingsStore.lang === 'en' ? 'Recent apps' : 'Apps recientes'}</span><kbd>Alt + S</kbd></div>
    <div class="shortcut-row"><span>{settingsStore.lang === 'en' ? 'Turn screen off / on' : 'Apagar / encender pantalla del móvil'}</span><kbd>Alt + O / Alt + Shift + O</kbd></div>
    <div class="shortcut-row"><span>{settingsStore.lang === 'en' ? 'Volume up / down' : 'Subir / bajar volumen'}</span><kbd>Alt + ↑ / ↓</kbd></div>
    <div class="shortcut-row"><span>{settingsStore.lang === 'en' ? 'Expand notifications' : 'Abrir notificaciones'}</span><kbd>Alt + N</kbd></div>
    <div class="shortcut-row"><span>{settingsStore.lang === 'en' ? 'Rotate screen' : 'Rotar pantalla'}</span><kbd>Alt + R</kbd></div>
    <div class="shortcut-row"><span>{settingsStore.lang === 'en' ? 'Send file / install APK' : 'Enviar archivo o instalar APK'}</span><kbd>{settingsStore.lang === 'en' ? 'Drag & drop' : 'Arrastrar y soltar'}</kbd></div>
  </div>
</dialog>

<!-- Modal: Diagnóstico -->
<dialog
  class="modal modal-wide"
  bind:this={diagDlg}
  onclose={() => { appStore.diagModalOpen = false; }}
  onclick={(e) => { if (e.target === diagDlg) appStore.diagModalOpen = false; }}
>
  <div class="modal-head">
    <h2>{settingsStore.tr('diagTitle')}</h2>
    <button type="button" class="btn btn-icon btn-ghost" aria-label={settingsStore.tr('winClose')} onclick={() => { appStore.diagModalOpen = false; }}>
      <svg class="ico"><use href="#i-x"/></svg>
    </button>
  </div>
  <div class="diag-list">
    {#if appStore.diagLoading}
      <p class="desc">{settingsStore.tr('diagChecking')}</p>
    {:else if appStore.diagResult?.checks}
      {#each appStore.diagResult.checks as c (c.id)}
        <div class="diag-item" data-status={c.status}>
          <span class="diag-dot"></span>
          <div class="diag-body">
            <b>{c.label}</b>
            <span>{c.detail || ''}</span>
            {#if c.hint}
              <small>{c.hint}</small>
            {/if}
          </div>
        </div>
      {/each}
    {/if}
  </div>

  <details class="manual-wifi" style="margin-top:var(--s3)">
    <summary>{settingsStore.tr('brandGuideTitle')}</summary>
    <div class="brand-tips">
      <div><b>Xiaomi / Redmi / POCO (MIUI / HyperOS):</b> {settingsStore.lang === 'en' ? 'enable USB debugging AND USB debugging (Security settings) for touch/keyboard input.' : 'activa Depuración USB y también Depuración USB (Ajustes de seguridad) para poder tocar y escribir desde el PC.'}</div>
      <div><b>Samsung:</b> {settingsStore.lang === 'en' ? 'Settings › About phone › Software information › tap Build number 7 times.' : 'Ajustes › Acerca del teléfono › Información del software › toca 7 veces Número de compilación.'}</div>
      <div><b>USB:</b> {settingsStore.lang === 'en' ? 'some cables are charge-only; try a data USB cable if the phone does not prompt.' : 'muchos cables económicos son solo de carga; si el teléfono no pide permiso, prueba otro cable o puerto USB.'}</div>
      <div><b>Linux:</b> <code>sudo apt install adb scrcpy</code> · PipeWire {settingsStore.lang === 'en' ? 'works out of the box without sudo.' : 'funciona sin sudo y con Secure Boot activo.'}</div>
    </div>
  </details>

  <div class="modal-footer" style="margin-top:var(--s3)">
    <button type="button" class="btn btn-ghost" onclick={copyDiagSummary}>{settingsStore.tr('copySummary')}</button>
    <button type="button" class="btn btn-primary" onclick={() => appStore.runDiagnostics()}>{settingsStore.tr('recheck')}</button>
  </div>
</dialog>

<!-- Diálogo de Confirmación -->
<dialog
  class="modal"
  bind:this={confirmDlg}
  onclose={() => { if (appStore.confirmState.open) appStore.resolveConfirm(false); }}
>
  <div class="modal-head">
    <h2>{appStore.confirmState.title || settingsStore.tr('confirmTitle')}</h2>
    <button type="button" class="btn btn-icon btn-ghost" aria-label={settingsStore.tr('winClose')} onclick={() => appStore.resolveConfirm(false)}>
      <svg class="ico"><use href="#i-x"/></svg>
    </button>
  </div>
  <p class="desc">{appStore.confirmState.message}</p>
  <div class="modal-footer">
    <button type="button" class="btn btn-ghost" onclick={() => appStore.resolveConfirm(false)}>{settingsStore.tr('cancel')}</button>
    <button type="button" class="btn btn-primary" onclick={() => appStore.resolveConfirm(true)}>{appStore.confirmState.okLabel || settingsStore.tr('continueBtn')}</button>
  </div>
</dialog>

<!-- Contenedor de Toasts -->
<div class="toast-container" id="toastContainer">
  {#each toasts.items as toast (toast.id)}
    <div class="toast {toast.type}">
      <span>{toast.message}</span>
      {#if toast.actionLabel && toast.onAction}
        <button
          type="button"
          class="toast-action"
          onclick={() => {
            toast.onAction?.();
            toasts.dismiss(toast.id);
          }}
        >
          {toast.actionLabel}
        </button>
      {/if}
    </div>
  {/each}
</div>
