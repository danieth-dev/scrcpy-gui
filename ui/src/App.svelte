<script lang="ts">
  import { onMount } from 'svelte';
  import DevicesView from './components/DevicesView.svelte';
  import IconSprite from './components/IconSprite.svelte';
  import Modals from './components/Modals.svelte';
  import SettingsView from './components/SettingsView.svelte';
  import Titlebar from './components/Titlebar.svelte';
  import { appStore } from './lib/stores/app.svelte';

  onMount(() => {
    appStore.init();
    return () => appStore.destroy();
  });
</script>

<IconSprite />

<div class="app">
  <Titlebar />
  <main class="stage">
    {#if appStore.view === 'devices'}
      <DevicesView />
    {:else}
      <SettingsView />
    {/if}
  </main>
</div>

<Modals />
