<script lang="ts">
  import { batterySegments, deviceStableKey, formatDuration } from '../lib/format';
  import { appStore } from '../lib/stores/app.svelte';
  import { settingsStore } from '../lib/stores/settings.svelte';
  import type { DeviceInfo } from '../lib/types';
  import ScreenQuickBar from './ScreenQuickBar.svelte';
  import VcamQuickBar from './VcamQuickBar.svelte';

  let { dev }: { dev: DeviceInfo } = $props();

  let isUnauth = $derived(dev.state === 'unauthorized');
  let session = $derived(appStore.sessions[dev.serial]);
  let isRunning = $derived(Boolean(session));
  let isCamFallbackRunning = $derived(Boolean(session && session.mode === 'camera'));
  let isVcamRunning = $derived(Boolean(appStore.vcam.running && appStore.vcam.serial === dev.serial));
  let isVcamWindow = $derived(isVcamRunning && appStore.vcam.showWindow);
  let isVcamHeadless = $derived(isVcamRunning && !appStore.vcam.showWindow);
  let isVcamPaused = $derived(isVcamRunning && appStore.vcam.paused);
  let isCamWindowActive = $derived(isVcamWindow || isCamFallbackRunning);
  let showVcamStrip = $derived(isVcamRunning && !isRunning);
  let isScreenRunning = $derived(isRunning && !isCamFallbackRunning);
  let isRecording = $derived(Boolean(isScreenRunning && session?.recording));
  let isReconnecting = $derived(Boolean(appStore.reconnecting[dev.serial]));

  let vcamDisplayName = $derived(
    appStore.platform === 'linux'
      ? appStore.vcam.deviceName || 'v4l2loopback'
      : appStore.vcam.deviceName || 'Unity Video Capture'
  );

  let hasWifiPeer = $derived.by(() => {
    const key = deviceStableKey(dev);
    return appStore.devices.some(
      (other) => other.isWifi && (!other.state || other.state === 'device') && deviceStableKey(other) === key
    );
  });
  let canEnableWifi = $derived(!dev.isWifi && !hasWifiPeer);

  let health = $derived(appStore.health[dev.serial]);
  let healthClass = $derived.by(() => {
    if (!health || health.active === false || health.batteryTemp == null) return '';
    const temp = Number(health.batteryTemp);
    const ts = health.thermalStatus ?? 0;
    const lvl = health.level ?? 0;
    if (lvl >= 2 || ts >= 3 || temp >= 43) return 'hot';
    if (lvl >= 1 || ts >= 2 || temp >= 39) return 'warm';
    return '';
  });

  let liveTag = $derived(
    showVcamStrip
      ? isVcamPaused
        ? settingsStore.tr('liveTagPaused')
        : isVcamWindow
          ? settingsStore.tr('liveTagCamWin')
          : settingsStore.tr('liveTagVcam')
      : settingsStore.tr('liveTagMirror')
  );

  let liveRes = $derived(
    showVcamStrip
      ? (appStore.vcam.resolution || '1920x1080').replace('x', '×')
      : session?.resolution || settingsStore.tr('nativeRes')
  );

  let timerText = $derived(
    formatDuration(showVcamStrip ? appStore.vcam.startedAt : session?.startedAt, appStore.nowMs)
  );

  let camBtnTitle = $derived(
    isCamWindowActive
      ? isVcamWindow
        ? settingsStore.tr('camBtnStopBoth')
        : settingsStore.tr('camBtnStopWin')
      : isVcamHeadless
        ? settingsStore.tr('camBtnShowPreview')
        : appStore.vcam.isDriverInstalled
          ? settingsStore.tr('camBtnOpenBoth', { name: vcamDisplayName })
          : settingsStore.tr('camBtnWindowOnly')
  );

  let vcamBtnTitle = $derived(
    isVcamHeadless
      ? settingsStore.tr('vcamBtnStop')
      : isVcamWindow
        ? settingsStore.tr('vcamBtnHideWin')
        : settingsStore.tr('vcamBtnHeadless')
  );

  let battFilled = $derived(batterySegments(dev.batteryLevel));
</script>

{#if isUnauth}
  <article class="device" data-serial={dev.serial} data-state="unauthorized" data-live="false">
    <div class="device-top">
      <div class="thumb"><svg class="ico"><use href="#i-warn"/></svg></div>
      <div>
        <h3>{settingsStore.tr('unauthTitle')}</h3>
        <span class="serial mono">{dev.serial}</span>
      </div>
    </div>
    <div class="meta">
      <span class="chip">
        <svg class="ico"><use href={dev.isWifi ? '#i-wifi' : '#i-usb'}/></svg>
        {dev.isWifi ? 'Wi-Fi' : 'USB'}
      </span>
      <span class="chip temp warm">{settingsStore.tr('unauthChip')}</span>
    </div>
    <p class="unauth-note">
      {settingsStore.tr('unauthNotePrefix')} <b>{settingsStore.tr('unauthNoteBold1')}</b> {settingsStore.tr('unauthNoteMid')} <b>{settingsStore.tr('unauthNoteBold2')}</b>.
    </p>
    <div class="actions">
      <button type="button" class="btn btn-recheck" onclick={() => appStore.refreshDevices()}>
        <svg class="ico"><use href="#i-refresh"/></svg>{settingsStore.tr('recheckBtn')}
      </button>
    </div>
  </article>
{:else}
  <article class="device" data-serial={dev.serial} data-live={isRunning || isVcamRunning ? 'true' : 'false'}>
    <div class="device-top">
      <div class="thumb"><svg class="ico"><use href="#i-phone"/></svg></div>
      <div>
        <h3>{dev.brand ? `${dev.brand} ${dev.model}` : dev.model || dev.serial}</h3>
        <span class="serial mono">{dev.serial}</span>
      </div>
      <button
        type="button"
        class="btn btn-icon btn-ghost btn-more"
        aria-label={settingsStore.tr('moreOptions')}
        title={settingsStore.tr('moreOptions')}
        onclick={() => { appStore.deviceModalDev = dev; }}
      >
        <svg class="ico"><use href="#i-more"/></svg>
      </button>
    </div>

    <div class="meta">
      <span class="chip">
        <svg class="ico"><use href={dev.isWifi ? '#i-wifi' : '#i-usb'}/></svg>
        {dev.isWifi ? 'Wi-Fi' : 'USB'}
      </span>

      {#if dev.androidVersion}
        <span class="chip">Android {dev.androidVersion}</span>
      {/if}

      {#if dev.batteryLevel}
        <span class="batt">
          <span class="batt-bar" aria-hidden="true">
            {#each [0, 1, 2, 3, 4] as i (i)}
              <span class:off={i >= battFilled}></span>
            {/each}
          </span>
          {dev.batteryLevel}%
        </span>
      {/if}

      {#if isRecording}
        <span class="chip temp hot">{settingsStore.tr('recordingMp4')}</span>
      {/if}

      {#if isVcamRunning}
        {#if isVcamPaused}
          <span class="chip temp warm" title={settingsStore.tr('vcamPausedChipTitle')}>
            {settingsStore.tr('vcamPausedChip')}
          </span>
        {:else if appStore.vcam.consumerActive}
          <span
            class="chip"
            style="color:var(--accent);border-color:var(--accent)"
            title={settingsStore.tr('vcamInUseChipTitle')}
          >
            {settingsStore.tr('vcamInUseChip', { name: vcamDisplayName })}
          </span>
        {:else}
          <span
            class="chip"
            style="color:var(--accent);border-color:var(--accent)"
            title={settingsStore.tr('vcamActiveChipTitle')}
          >
            {settingsStore.tr('vcamActiveChip', { name: vcamDisplayName })}
          </span>
        {/if}
      {/if}

      {#if health && health.active !== false && health.batteryTemp != null}
        <span
          class="chip temp {healthClass}"
          title={settingsStore.tr(
            (health.level ?? 0) > 0 ? 'healthHotTitle' : 'healthTempTitle',
            { temp: Number(health.batteryTemp).toFixed(1) }
          )}
        >
          {Number(health.batteryTemp).toFixed(0)} °C
        </span>
      {/if}

      {#if isReconnecting}
        <span class="chip temp warm reconn">{settingsStore.tr('reconnectingChip')}</span>
      {/if}
    </div>

    <div class="live-strip" class:is-paused={showVcamStrip && isVcamPaused}>
      <span class="tag"><span class="led"></span>{liveTag}</span>
      <span class="readout mono">
        <span class="session-res">{liveRes}</span>
        {#if showVcamStrip}
          <span
            class="vcam-fps"
            title={`Decoded: ${appStore.vcam.decodedFps ?? '—'} fps · Dropped (2 s): ${appStore.vcam.dropped ?? '—'}`}
          >
            {appStore.vcam.fps ? appStore.vcam.fps : '—'} fps
          </span>
        {:else}
          <span>{session?.fps || 60} fps</span>
        {/if}
        <span class="session-timer">{timerText}</span>
      </span>
    </div>

    {#if isScreenRunning}
      <ScreenQuickBar serial={dev.serial} {isRecording} />
    {/if}

    {#if isVcamRunning}
      <VcamQuickBar {vcamDisplayName} />
    {/if}

    <div class="actions">
      <button type="button" class="btn btn-primary go" onclick={() => appStore.launchSession(dev.serial, 'mirror')}>
        <svg class="ico"><use href="#i-monitor"/></svg>{settingsStore.tr('actionScreen')}
      </button>

      <button
        type="button"
        class="btn btn-danger stop"
        onclick={() => {
          if (isRunning) appStore.stopSession(dev.serial);
          else if (isVcamRunning) appStore.stopVirtualCam();
        }}
      >
        <svg class="ico"><use href="#i-stop"/></svg>{settingsStore.tr('actionStop')}
      </button>

      <button
        type="button"
        class="btn btn-cam"
        class:btn-danger={isCamWindowActive}
        aria-label={settingsStore.tr('actionWebcam')}
        title={camBtnTitle}
        onclick={() => appStore.toggleCameraWindow(dev.serial)}
      >
        <svg class="ico"><use href={isCamWindowActive ? '#i-stop' : '#i-camera'}/></svg>
        {isCamWindowActive
          ? settingsStore.tr('actionStop')
          : isVcamHeadless
            ? settingsStore.tr('actionShowWindow')
            : settingsStore.tr('actionWebcam')}
      </button>

      <button
        type="button"
        class="btn btn-icon btn-vcam"
        class:btn-danger={isVcamHeadless}
        aria-label={vcamBtnTitle}
        title={vcamBtnTitle}
        onclick={() => appStore.toggleVirtualCam(dev.serial)}
      >
        <svg class="ico"><use href={isVcamHeadless ? '#i-stop' : '#i-vcam'}/></svg>
      </button>

      {#if canEnableWifi}
        <button
          type="button"
          class="btn btn-icon btn-to-wifi"
          aria-label={settingsStore.tr('actionToWifi')}
          title={settingsStore.tr('actionToWifi')}
          onclick={() => appStore.enableWifiForDevice(dev)}
        >
          <svg class="ico"><use href="#i-wifi"/></svg>
        </button>
      {/if}
    </div>
  </article>
{/if}
