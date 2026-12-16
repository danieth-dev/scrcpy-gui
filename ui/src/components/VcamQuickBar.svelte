<script lang="ts">
  import { appStore } from '../lib/stores/app.svelte';
  import { settingsStore } from '../lib/stores/settings.svelte';

  let { vcamDisplayName }: { vcamDisplayName: string } = $props();

  let curFacing = $derived(
    (appStore.vcam.profile?.facing || settingsStore.data.cameraFacing || 'front') === 'back'
      ? 'back'
      : 'front'
  );
  let curVert = $derived(settingsStore.data.orientation === 'vertical');
  let curMirror = $derived(settingsStore.data.cameraMirror);
  let curTorch = $derived(settingsStore.data.cameraTorch);
  let maxZoom = $derived(Math.min(Math.max(appStore.activeCameraOption.zoomMax ?? 5, 1), 10));
  let torchAllowed = $derived(curFacing === 'back' && (appStore.hasRealCameraCaps ? Boolean(appStore.activeCameraOption.torch) : true));
  let zoomPct = $derived(
    maxZoom > 1 ? (((settingsStore.data.cameraZoom - 1) / (maxZoom - 1)) * 100).toFixed(1) + '%' : '0%'
  );

  function onZoomChange(e: Event) {
    const val = parseFloat((e.currentTarget as HTMLInputElement).value) || 1;
    settingsStore.data.cameraZoom = val;
    appStore.commitSettings();
  }
</script>

<div class="vcam-bar" aria-label="Webcam quick controls">
  <div class="vcam-ctrls">
    <button
      type="button"
      class="vcam-ctrl"
      title={settingsStore.tr('vcFacingTitle')}
      onclick={() => appStore.handleLiveVcamControl('facing')}
    >
      <svg class="ico"><use href="#i-switch-cam"/></svg>{curFacing === 'back' ? settingsStore.tr('vcBack') : settingsStore.tr('vcFront')}
    </button>

    <button
      type="button"
      class="vcam-ctrl"
      class:is-on={curVert}
      title={settingsStore.tr('vcOrientTitle')}
      onclick={() => appStore.handleLiveVcamControl('orient')}
    >
      <svg class="ico"><use href="#i-rotate"/></svg>{curVert ? settingsStore.tr('vcVertical') : settingsStore.tr('vcHorizontal')}
    </button>

    <button
      type="button"
      class="vcam-ctrl"
      class:is-on={curMirror}
      title={settingsStore.tr('vcMirrorTitle') + (appStore.vcam.supportsLiveControls ? settingsStore.tr('vcMirrorInstant') : '')}
      onclick={() => appStore.handleLiveVcamControl('mirror')}
    >
      <svg class="ico"><use href="#i-flip"/></svg>{settingsStore.tr('vcMirror')}
    </button>

    {#if appStore.vcam.supportsLiveControls}
      <button
        type="button"
        class="vcam-ctrl"
        class:is-warn={appStore.vcam.paused}
        title={appStore.vcam.paused ? settingsStore.tr('vcResumeTitle') : settingsStore.tr('vcPauseTitle')}
        onclick={() => appStore.handleLiveVcamControl('pause')}
      >
        <svg class="ico"><use href={appStore.vcam.paused ? '#i-play' : '#i-pause'}/></svg>
        {appStore.vcam.paused ? settingsStore.tr('vcResume') : settingsStore.tr('vcPause')}
      </button>
    {/if}

    <button
      type="button"
      class="vcam-ctrl"
      class:is-on={appStore.vcam.screenOff}
      title={appStore.vcam.screenOff ? settingsStore.tr('vcScreenOffOnTitle') : settingsStore.tr('vcScreenOffOffTitle')}
      onclick={() => appStore.handleLiveVcamControl('screenOff')}
    >
      <svg class="ico"><use href="#i-screen-off"/></svg>
      {appStore.vcam.screenOff ? settingsStore.tr('vcScreenOffOn') : settingsStore.tr('vcScreenOffOff')}
    </button>

    <button
      type="button"
      class="vcam-ctrl"
      class:is-on={curTorch && torchAllowed}
      disabled={!torchAllowed}
      title={torchAllowed ? settingsStore.tr('vcTorchTitle') : settingsStore.tr('vcTorchDisabled')}
      onclick={() => appStore.handleLiveVcamControl('torch')}
    >
      <svg class="ico"><use href="#i-flash"/></svg>{settingsStore.tr('vcTorch')}
    </button>

    <button
      type="button"
      class="vcam-ctrl"
      class:is-on={appStore.vcam.showWindow}
      title={appStore.vcam.showWindow ? settingsStore.tr('vcWindowHideTitle') : settingsStore.tr('vcWindowShowTitle')}
      onclick={() => appStore.handleLiveVcamControl('window')}
    >
      <svg class="ico"><use href={appStore.vcam.showWindow ? '#i-eye-off' : '#i-eye'}/></svg>
      {appStore.vcam.showWindow ? settingsStore.tr('actionHideWindow') : settingsStore.tr('actionShowWindow')}
    </button>

    {#if appStore.vcam.showWindow}
      <button
        type="button"
        class="vcam-ctrl"
        class:is-on={appStore.vcam.alwaysOnTop}
        title={settingsStore.tr('vcPinTitle')}
        onclick={() => appStore.handleLiveVcamControl('topmost')}
      >
        <svg class="ico"><use href="#i-pin"/></svg>{settingsStore.tr('vcPin')}
      </button>
    {/if}
  </div>

  <div class="vcam-zoom-row">
    <span>{settingsStore.tr('vcZoom')}</span>
    <input
      type="range"
      class="vcam-zoom-input"
      min="1"
      max={maxZoom}
      step="0.1"
      style={`--p:${zoomPct}`}
      bind:value={settingsStore.data.cameraZoom}
      onchange={onZoomChange}
      aria-label={settingsStore.tr('vcZoom')}
    >
    <output class="mono">{Number(settingsStore.data.cameraZoom || 1).toFixed(1)}×</output>
  </div>

  <div class="vcam-bar-tip">
    {#if appStore.vcam.screenOff}
      <b>{settingsStore.tr('vcScreenOffTipPrefix')}</b>
    {/if}
    {#if appStore.platform === 'linux'}
      {settingsStore.tr('vcTipLinux', { name: vcamDisplayName })}
    {:else}
      {settingsStore.tr('vcTipWin', { name: vcamDisplayName })}{appStore.vcam.showWindow ? settingsStore.tr('vcTipWinExtra') : '.'}
    {/if}
  </div>
</div>
