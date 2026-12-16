<script lang="ts">
  import { api } from '../lib/ipc';
  import { appStore } from '../lib/stores/app.svelte';
  import { settingsStore } from '../lib/stores/settings.svelte';

  let closeTitle = $derived(
    appStore.activeSessionCount > 0 ? settingsStore.tr('winCloseTray') : settingsStore.tr('winClose')
  );
</script>

<header class="titlebar" id="titlebar" data-tauri-drag-region>
  <div class="brand" data-tauri-drag-region>
    <img class="logo" src="logo.png" alt="" draggable="false">scrcpy
  </div>
  <nav class="topnav" aria-label="Navigation">
    <button
      class="nav"
      type="button"
      aria-current={appStore.view === 'devices' ? 'page' : undefined}
      onclick={() => appStore.setView('devices')}
    >
      <svg class="ico"><use href="#i-phone"/></svg>{settingsStore.tr('navDevices')}
    </button>
    <button
      class="nav"
      type="button"
      aria-current={appStore.view === 'settings' ? 'page' : undefined}
      onclick={() => appStore.setView('settings')}
    >
      <svg class="ico"><use href="#i-sliders"/></svg>{settingsStore.tr('navSettings')}
    </button>
  </nav>
  <div class="winctl">
    <button type="button" aria-label={settingsStore.tr('winMinimize')} onclick={() => api.minimize()}>
      <svg class="ico"><use href="#i-min"/></svg>
    </button>
    <button type="button" aria-label={settingsStore.tr('winMaximize')} onclick={() => api.maximize()}>
      <svg class="ico"><use href="#i-max"/></svg>
    </button>
    <button
      type="button"
      class="close"
      aria-label={settingsStore.tr('winClose')}
      title={closeTitle}
      onclick={() => api.close()}
    >
      <svg class="ico"><use href="#i-x"/></svg>
    </button>
  </div>
</header>
