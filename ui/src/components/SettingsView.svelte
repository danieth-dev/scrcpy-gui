<script lang="ts">
  import {
    describeProfile,
    formatSizeForOrientation,
    fpsInfoForCamSize,
    pickNearestNumber,
    tierName,
  } from '../lib/format';
  import { api } from '../lib/ipc';
  import { appStore } from '../lib/stores/app.svelte';
  import { settingsStore } from '../lib/stores/settings.svelte';
  import { toasts } from '../lib/stores/toasts.svelte';
  import type {
    AutoConnectAction,
    CameraFacing,
    LangPref,
    OrientationMode,
    PresetId,
    VideoCodec,
  } from '../lib/types';

  let s = $derived(settingsStore.data);
  let cam = $derived(appStore.activeCameraOption);
  let bestSize = $derived(cam.sizes[0]);
  let isMax = $derived(s.quality === 'max');

  let fpsInfo = $derived(fpsInfoForCamSize(cam, s.maxSize));
  let maxZoom = $derived(Math.min(Math.max(cam.zoomMax ?? 5, 1), 10));
  let torchSupported = $derived(appStore.hasRealCameraCaps ? Boolean(cam.torch) : true);
  let hwCodecs = $derived(appStore.lastCaps?.hwCodecs ?? []);

  let specMaxText = $derived.by(() => {
    const mp = appStore.lastCaps?.maxProfile;
    if (!mp) return settingsStore.tr('presetMaxSpec');
    return `${tierName(Math.min(mp.width, mp.height))} · ${mp.fps} fps`;
  });

  let zoomPct = $derived(
    maxZoom > 1 ? (((s.cameraZoom - 1) / (maxZoom - 1)) * 100).toFixed(1) + '%' : '0%'
  );
  let brPct = $derived((((s.bitrate - 2) / (50 - 2)) * 100).toFixed(1) + '%');

  let vcamDriverUi = $derived.by(() => {
    const linux = appStore.platform === 'linux';
    const has64 = appStore.vcam.isDriverInstalled;
    const has32 = linux ? true : appStore.vcam.isDriver32Installed;
    const complete = has64 && has32;
    const devName = appStore.vcam.deviceName || '';

    if (linux) {
      const isPw = devName.includes('PipeWire');
      return {
        complete: isPw || complete,
        status: isPw
          ? settingsStore.tr('vcamReadyPipewire')
          : complete
            ? settingsStore.tr('vcamReady')
            : settingsStore.tr('vcamInactive'),
        btn: isPw
          ? settingsStore.tr('vcamBtnV4l2Opt')
          : complete
            ? settingsStore.tr('vcamBtnV4l2Reload')
            : settingsStore.tr('vcamBtnV4l2Enable'),
        hint: isPw
          ? settingsStore.tr('vcamHintPipewire')
          : complete
            ? settingsStore.tr('vcamHintV4l2Ready', { name: devName || 'v4l2loopback' })
            : settingsStore.tr('vcamHintLinuxSetup'),
      };
    }

    const hasMf = devName === 'scrcpy Camera';
    return {
      complete,
      status: complete
        ? settingsStore.tr('vcamInstalled')
        : has64
          ? settingsStore.tr('vcamIncomplete32')
          : settingsStore.tr('vcamNotInstalled'),
      btn: complete ? settingsStore.tr('vcamBtnRepair') : settingsStore.tr('vcamBtnInstall'),
      hint: hasMf
        ? settingsStore.tr('vcamHintWinMf')
        : complete
          ? settingsStore.tr('vcamHintWinUnity')
          : has64
            ? settingsStore.tr('vcamHintWin64Only')
            : settingsStore.tr('vcamHintWinMissing'),
    };
  });

  function applyPreset(preset: Exclude<PresetId, null>) {
    settingsStore.data.preset = preset;
    if (preset === 'max') {
      settingsStore.data.quality = 'max';
      settingsStore.data.maxSize = 0;
    } else if (preset === 'balanced') {
      settingsStore.data.quality = 'custom';
      settingsStore.data.maxSize = 1080;
      settingsStore.data.maxFps = pickNearestNumber(fpsInfoForCamSize(cam, 1080).fps, 30);
      settingsStore.data.bitrate = 12;
    } else {
      settingsStore.data.quality = 'custom';
      settingsStore.data.maxSize = 720;
      settingsStore.data.maxFps = pickNearestNumber(fpsInfoForCamSize(cam, 720).fps, 30);
      settingsStore.data.bitrate = 8;
    }
    appStore.commitSettings();
  }

  function markCustomAndCommit() {
    settingsStore.data.quality = 'custom';
    settingsStore.data.preset = null;
    appStore.commitSettings();
  }

  function onCamResChange(e: Event) {
    const nextSize = parseInt((e.currentTarget as HTMLSelectElement).value, 10) || 0;
    settingsStore.data.maxSize = nextSize;
    const nextFpsOpts = fpsInfoForCamSize(cam, nextSize).fps;
    settingsStore.data.maxFps = pickNearestNumber(nextFpsOpts, settingsStore.data.maxFps);
    markCustomAndCommit();
  }

  function onFacingChange(val: CameraFacing) {
    settingsStore.data.cameraFacing = val;
    if (val === 'front') settingsStore.data.cameraTorch = false;
    appStore.commitSettings();
  }

  function onOrientationChange(val: OrientationMode) {
    settingsStore.data.orientation = val;
    appStore.commitSettings();
  }

  function onCodecChange(val: VideoCodec) {
    settingsStore.data.codec = val;
    markCustomAndCommit();
  }

  function onAutoActionChange(val: AutoConnectAction) {
    settingsStore.data.autoConnectAction = val;
    appStore.commitAutomation();
  }

  function onLangChange(val: LangPref) {
    settingsStore.data.lang = val;
    settingsStore.save();
  }

  function onReset() {
    settingsStore.reset();
    appStore.commitSettings();
    toasts.show(settingsStore.tr('toastSettingsReset'), 'info');
  }
</script>

<section class="view" id="viewSettings">
  <div class="head">
    <div>
      <h1>{settingsStore.tr('settingsTitle')}</h1>
      <p class="sub">{settingsStore.tr('settingsSub')}</p>
    </div>
    <button type="button" class="btn btn-ghost" onclick={onReset}>
      <svg class="ico"><use href="#i-refresh"/></svg>{settingsStore.tr('resetSettings')}
    </button>
  </div>

  <fieldset class="presets" aria-label="Quick presets">
    <div class="preset">
      <input
        type="radio"
        name="preset"
        id="p0"
        value="max"
        checked={s.preset === 'max'}
        onchange={() => applyPreset('max')}
      >
      <label for="p0">
        <span class="preset-top"><svg class="ico"><use href="#i-bolt"/></svg><b>{settingsStore.tr('presetMaxTitle')}</b></span>
        <small>{settingsStore.tr('presetMaxDesc')}</small>
        <span class="spec mono">{specMaxText}</span>
      </label>
    </div>

    <div class="preset">
      <input
        type="radio"
        name="preset"
        id="p1"
        value="balanced"
        checked={s.preset === 'balanced'}
        onchange={() => applyPreset('balanced')}
      >
      <label for="p1">
        <span class="preset-top"><svg class="ico"><use href="#i-balance"/></svg><b>{settingsStore.tr('presetBalTitle')}</b></span>
        <small>{settingsStore.tr('presetBalDesc')}</small>
        <span class="spec mono">{settingsStore.tr('presetBalSpec')}</span>
      </label>
    </div>

    <div class="preset">
      <input
        type="radio"
        name="preset"
        id="p2"
        value="light"
        checked={s.preset === 'light'}
        onchange={() => applyPreset('light')}
      >
      <label for="p2">
        <span class="preset-top"><svg class="ico"><use href="#i-gamepad"/></svg><b>{settingsStore.tr('presetLightTitle')}</b></span>
        <small>{settingsStore.tr('presetLightDesc')}</small>
        <span class="spec mono">{settingsStore.tr('presetLightSpec')}</span>
      </label>
    </div>
  </fieldset>

  <div class="cols">
    <div class="panel" class:auto={isMax} id="panelImage">
      <h3>
        {settingsStore.tr('panelImage')}
        {#if isMax}
          <span class="chip auto-badge">{settingsStore.tr('autoBadge')}</span>
        {/if}
      </h3>
      <p class="caps-hint">
        {#if appStore.previewDevice && appStore.hasRealCameraCaps}
          {settingsStore.tr('capsHintLoaded', {
            name: `${appStore.previewDevice.brand || ''} ${appStore.previewDevice.model || appStore.previewDevice.serial}`.trim(),
          })}
        {:else}
          {settingsStore.tr('capsHintEmpty')}
        {/if}
      </p>

      <h4 class="subhead">{settingsStore.tr('subheadCamera')}</h4>
      <div class="row">
        <span class="lbl">{settingsStore.tr('cameraToUse')}</span>
        <div class="seg" role="radiogroup" aria-label={settingsStore.tr('cameraToUse')}>
          <label>
            <input type="radio" name="facing" value="front" checked={s.cameraFacing === 'front'} onchange={() => onFacingChange('front')}>
            <span>{settingsStore.tr('vcFront')}</span>
          </label>
          <label>
            <input type="radio" name="facing" value="back" checked={s.cameraFacing === 'back'} onchange={() => onFacingChange('back')}>
            <span>{settingsStore.tr('vcBack')}</span>
          </label>
        </div>
      </div>

      <div class="row">
        <label for="camRes">{settingsStore.tr('resolution')}</label>
        <select
          class="field quality-ctl"
          id="camRes"
          value={String(s.maxSize)}
          onchange={onCamResChange}
        >
          <option value="0">
            {appStore.hasRealCameraCaps && bestSize
              ? `${settingsStore.tr('maxOfPhone')} (${formatSizeForOrientation(bestSize[0], bestSize[1], s.orientation)})`
              : settingsStore.tr('maxOfPhone')}
          </option>
          {#each cam.sizes as [w, h] (`${w}x${h}`)}
            <option value={String(h)}>
              {tierName(h)} · {formatSizeForOrientation(w, h, s.orientation)}
            </option>
          {/each}
        </select>
      </div>

      <div class="row">
        <span class="lbl">
          {settingsStore.tr('smoothness')}
          {#if !fpsInfo.fps.includes(60) && fpsInfo.best60Height > 0 && fpsInfo.best60Height < fpsInfo.selectedHeight}
            <small class="row-hint">
              {settingsStore.tr(appStore.hasRealCameraCaps ? 'fps60AvailableAt' : 'fps60MaybeAt', {
                tier: tierName(fpsInfo.best60Height),
              })}
            </small>
          {:else if appStore.hasRealCameraCaps && s.maxFps === 60 && fpsInfo.highSpeedFps.includes(60)}
            <small class="row-hint">{settingsStore.tr('fps60HighSpeedNote')}</small>
          {/if}
        </span>
        <div class="seg quality-ctl" role="radiogroup" aria-label={settingsStore.tr('smoothness')}>
          {#each fpsInfo.fps as f (f)}
            <label>
              <input
                type="radio"
                name="camFps"
                value={f}
                checked={s.maxFps === f}
                onchange={() => {
                  settingsStore.data.maxFps = f;
                  markCustomAndCommit();
                }}
              >
              <span>{f} fps</span>
            </label>
          {/each}
        </div>
      </div>

      <div class="row">
        <label for="zoom">{settingsStore.tr('zoomLabel')}</label>
        <div class="range">
          <input
            type="range"
            id="zoom"
            min="1"
            max={maxZoom}
            step="0.1"
            style={`--p:${zoomPct}`}
            bind:value={settingsStore.data.cameraZoom}
            onchange={() => appStore.commitSettings()}
          >
          <output class="mono">{Number(s.cameraZoom).toFixed(1)}×</output>
        </div>
      </div>

      <div class="row" class:is-disabled={!torchSupported}>
        <span class="lbl">{settingsStore.tr('torchLabel')}</span>
        <label class="switch">
          <input
            type="checkbox"
            disabled={!torchSupported}
            bind:checked={settingsStore.data.cameraTorch}
            onchange={() => appStore.commitSettings()}
            aria-label={settingsStore.tr('torchLabel')}
          >
          <i></i>
        </label>
      </div>

      <h4 class="subhead">{settingsStore.tr('subheadFormat')}</h4>
      <div class="row">
        <span class="lbl">{settingsStore.tr('videoFormat')}</span>
        <div class="seg quality-ctl" role="radiogroup" aria-label={settingsStore.tr('videoFormat')}>
          {#each (['h264', 'h265', 'av1'] as const) as c (c)}
            {@const disabled = hwCodecs.length > 0 && !hwCodecs.includes(c)}
            <label class:is-disabled={disabled}>
              <input
                type="radio"
                name="codec"
                value={c}
                {disabled}
                checked={s.codec === c}
                onchange={() => onCodecChange(c)}
              >
              <span>{c.toUpperCase().replace('H', 'H.')}</span>
            </label>
          {/each}
        </div>
      </div>

      <div class="row">
        <label for="br">{settingsStore.tr('imageQuality')}</label>
        <div class="range quality-ctl">
          <input
            type="range"
            id="br"
            min="2"
            max="50"
            style={`--p:${brPct}`}
            bind:value={settingsStore.data.bitrate}
            onchange={markCustomAndCommit}
          >
          <output class="mono">{s.bitrate} Mbps</output>
        </div>
      </div>

      <div class="row">
        <span class="lbl">{settingsStore.tr('orientation')}</span>
        <div class="seg" role="radiogroup" aria-label={settingsStore.tr('orientation')}>
          <label>
            <input type="radio" name="rot" value="0" checked={s.orientation === '0'} onchange={() => onOrientationChange('0')}>
            <span>{settingsStore.tr('vcHorizontal')}</span>
          </label>
          <label>
            <input type="radio" name="rot" value="vertical" checked={s.orientation === 'vertical'} onchange={() => onOrientationChange('vertical')}>
            <span>{settingsStore.tr('vcVertical')}</span>
          </label>
        </div>
      </div>

      <div class="row">
        <span class="lbl">{settingsStore.tr('cameraMirror')}</span>
        <label class="switch">
          <input
            type="checkbox"
            bind:checked={settingsStore.data.cameraMirror}
            onchange={() => appStore.commitSettings()}
            aria-label={settingsStore.tr('cameraMirror')}
          >
          <i></i>
        </label>
      </div>

      {#if appStore.previewDevice && appStore.lastCaps?.profile}
        <div class="profile-preview" aria-live="polite">
          <span class="pp-title">
            {settingsStore.tr('willApplyTo')}
            <b>{appStore.previewDevice.model || appStore.previewDevice.serial}</b>
          </span>
          <p class="mono">{describeProfile(appStore.lastCaps.profile, settingsStore.lang)}</p>
          {#if appStore.lastCaps.profile.notes?.length}
            <ul>
              {#each appStore.lastCaps.profile.notes as note (note)}
                <li>{note}</li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    </div>

    <div class="col-stack">
      <div class="panel">
        <h3>{settingsStore.tr('panelBehavior')}</h3>

        <div class="row">
          <span class="lbl">
            {settingsStore.tr('audioLbl')}
            <small class="row-hint">{settingsStore.tr('audioHint')}</small>
          </span>
          <label class="switch">
            <input
              type="checkbox"
              bind:checked={settingsStore.data.audioEnabled}
              onchange={() => {
                settingsStore.data.noAudio = !settingsStore.data.audioEnabled;
                appStore.commitSettings();
              }}
              aria-label={settingsStore.tr('audioLbl')}
            >
            <i></i>
          </label>
        </div>

        <div class="row">
          <span class="lbl">
            {settingsStore.tr('topmostLbl')}
            <small class="row-hint">{settingsStore.tr('topmostHint')}</small>
          </span>
          <label class="switch">
            <input
              type="checkbox"
              bind:checked={settingsStore.data.alwaysOnTop}
              onchange={() => appStore.commitSettings()}
              aria-label={settingsStore.tr('topmostLbl')}
            >
            <i></i>
          </label>
        </div>

        <div class="row">
          <span class="lbl">
            {settingsStore.tr('stayAwakeLbl')}
            <small class="row-hint">{settingsStore.tr('stayAwakeHint')}</small>
          </span>
          <label class="switch">
            <input
              type="checkbox"
              bind:checked={settingsStore.data.stayAwake}
              onchange={() => appStore.commitSettings()}
              aria-label={settingsStore.tr('stayAwakeLbl')}
            >
            <i></i>
          </label>
        </div>

        <div class="row">
          <span class="lbl">
            {settingsStore.tr('screenOffLbl')}
            <small class="row-hint">{settingsStore.tr('screenOffHint')}</small>
          </span>
          <label class="switch">
            <input
              type="checkbox"
              bind:checked={settingsStore.data.screenOff}
              onchange={() => appStore.commitSettings()}
              aria-label={settingsStore.tr('screenOffLbl')}
            >
            <i></i>
          </label>
        </div>

        <div class="row">
          <span class="lbl">
            {settingsStore.tr('protectionLbl')}
            <small class="row-hint">{settingsStore.tr('protectionHint')}</small>
          </span>
          <label class="switch">
            <input
              type="checkbox"
              bind:checked={settingsStore.data.deviceProtection}
              onchange={() => appStore.commitSettings()}
              aria-label={settingsStore.tr('protectionLbl')}
            >
            <i></i>
          </label>
        </div>

        <h4 class="subhead">{settingsStore.tr('subheadAutoConnect')}</h4>
        <div class="row row-stack">
          <span class="lbl">
            {settingsStore.tr('onConnectLbl')}
            <small class="row-hint">{settingsStore.tr('onConnectHint')}</small>
          </span>
          <div class="seg seg-full" role="radiogroup" aria-label={settingsStore.tr('onConnectLbl')}>
            <label>
              <input type="radio" name="autoAction" value="none" checked={s.autoConnectAction === 'none'} onchange={() => onAutoActionChange('none')}>
              <span>{settingsStore.tr('autoActionNone')}</span>
            </label>
            <label>
              <input type="radio" name="autoAction" value="mirror" checked={s.autoConnectAction === 'mirror'} onchange={() => onAutoActionChange('mirror')}>
              <span>{settingsStore.tr('actionScreen')}</span>
            </label>
            <label>
              <input type="radio" name="autoAction" value="vcam" checked={s.autoConnectAction === 'vcam'} onchange={() => onAutoActionChange('vcam')}>
              <span>{settingsStore.tr('actionWebcam')}</span>
            </label>
          </div>
        </div>

        <div class="row">
          <span class="lbl">
            {settingsStore.tr('autoWifiUsbLbl')}
            <small class="row-hint">{settingsStore.tr('autoWifiUsbHint')}</small>
          </span>
          <label class="switch">
            <input
              type="checkbox"
              bind:checked={settingsStore.data.autoWifiOnUsb}
              onchange={() => appStore.commitAutomation()}
              aria-label={settingsStore.tr('autoWifiUsbLbl')}
            >
            <i></i>
          </label>
        </div>

        <div class="row">
          <span class="lbl">
            {settingsStore.tr('autoReconnectWifiLbl')}
            <small class="row-hint">{settingsStore.tr('autoReconnectWifiHint')}</small>
          </span>
          <label class="switch">
            <input
              type="checkbox"
              bind:checked={settingsStore.data.autoReconnectWifi}
              onchange={() => appStore.commitAutomation()}
              aria-label={settingsStore.tr('autoReconnectWifiLbl')}
            >
            <i></i>
          </label>
        </div>

        <div class="row">
          <span class="lbl">
            {appStore.platform === 'linux' ? settingsStore.tr('autostartLinuxLbl') : settingsStore.tr('autostartWinLbl')}
            <small class="row-hint">{settingsStore.tr('autostartHint')}</small>
          </span>
          <label class="switch">
            <input
              type="checkbox"
              disabled={appStore.autostartBusy}
              checked={appStore.autostartEnabled}
              onchange={(e) => appStore.toggleAutostart((e.currentTarget as HTMLInputElement).checked)}
              aria-label={settingsStore.tr('autostartWinLbl')}
            >
            <i></i>
          </label>
        </div>

        <div class="row">
          <span class="lbl">{settingsStore.tr('languageLbl')}</span>
          <div class="seg" role="radiogroup" aria-label={settingsStore.tr('languageLbl')}>
            <label>
              <input type="radio" name="lang" value="auto" checked={s.lang === 'auto'} onchange={() => onLangChange('auto')}>
              <span>{settingsStore.tr('langAuto')}</span>
            </label>
            <label>
              <input type="radio" name="lang" value="es" checked={s.lang === 'es'} onchange={() => onLangChange('es')}>
              <span>Español</span>
            </label>
            <label>
              <input type="radio" name="lang" value="en" checked={s.lang === 'en'} onchange={() => onLangChange('en')}>
              <span>English</span>
            </label>
          </div>
        </div>
      </div>

      <div class="panel panel-vcam">
        <h3 class="panel-head-row">
          <span>{settingsStore.tr('panelVcam')}</span>
          <span
            class="chip"
            style={`color:${vcamDriverUi.complete ? 'var(--accent)' : 'var(--warn)'};border-color:${vcamDriverUi.complete ? 'var(--accent)' : 'var(--warn)'}`}
          >
            {vcamDriverUi.status}
          </span>
        </h3>
        <p class="vcam-hint">{vcamDriverUi.hint}</p>
        <div class="vcam-actions">
          <button
            type="button"
            class="btn"
            class:btn-primary={!vcamDriverUi.complete}
            class:btn-ghost={vcamDriverUi.complete}
            onclick={() => appStore.installVcamDriver()}
          >
            <svg class="ico"><use href="#i-gear"/></svg>{vcamDriverUi.btn}
          </button>
        </div>
      </div>

      <div class="panel panel-about">
        <h3>{settingsStore.tr('panelAbout')}</h3>
        <div class="about-top">
          <img class="logo" src="logo.png" alt="" draggable="false">
          <div>
            <b>scrcpy GUI <span class="mono">v{appStore.appVersion}</span></b>
            <p class="vcam-hint">{settingsStore.tr('aboutDesc')}</p>
          </div>
        </div>
        <div class="about-actions">
          <button type="button" class="btn" onclick={() => appStore.openDiagnostics()}>
            <svg class="ico"><use href="#i-diag"/></svg>{settingsStore.tr('diagnostics')}
          </button>
          <button
            type="button"
            class="btn"
            disabled={appStore.checkingUpdates}
            onclick={() => appStore.checkUpdatesManual()}
          >
            <svg class="ico"><use href="#i-refresh"/></svg>
            {appStore.checkingUpdates ? settingsStore.tr('checkingUpdates') : settingsStore.tr('checkUpdates')}
          </button>
          <button
            type="button"
            class="btn btn-ghost"
            onclick={() => api.openExternal('https://github.com/danieth-dev/scrcpy-gui')}
          >
            <svg class="ico"><use href="#i-external"/></svg>GitHub
          </button>
        </div>
      </div>
    </div>
  </div>
</section>
