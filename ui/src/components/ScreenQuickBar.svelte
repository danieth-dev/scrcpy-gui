<script lang="ts">
  import { appStore } from '../lib/stores/app.svelte';
  import { settingsStore } from '../lib/stores/settings.svelte';

  let { serial, isRecording }: { serial: string; isRecording: boolean } = $props();
</script>

<div class="vcam-bar screen-bar" aria-label="Screen tools">
  <div class="vcam-ctrls">
    <button
      type="button"
      class="vcam-ctrl"
      title={settingsStore.tr('scScreenshotTitle')}
      onclick={() => appStore.handleScreenTool(serial, 'screenshot')}
    >
      <svg class="ico"><use href="#i-screenshot"/></svg>{settingsStore.tr('scScreenshot')}
    </button>

    <button
      type="button"
      class="vcam-ctrl"
      class:is-rec={isRecording}
      title={isRecording ? settingsStore.tr('scRecordStopTitle') : settingsStore.tr('scRecordTitle')}
      onclick={() => appStore.handleScreenTool(serial, 'record')}
    >
      <svg class="ico"><use href="#i-record"/></svg>{isRecording ? settingsStore.tr('scRecordStop') : settingsStore.tr('scRecord')}
    </button>

    <button
      type="button"
      class="vcam-ctrl"
      class:is-on={settingsStore.data.alwaysOnTop}
      title={settingsStore.tr('scPinTitle')}
      onclick={() => appStore.handleScreenTool(serial, 'topmost')}
    >
      <svg class="ico"><use href="#i-pin"/></svg>{settingsStore.tr('vcPin')}
    </button>

    <button
      type="button"
      class="vcam-ctrl"
      title={settingsStore.tr('scSendFileTitle')}
      onclick={() => appStore.handleScreenTool(serial, 'sendfile')}
    >
      <svg class="ico"><use href="#i-upload"/></svg>{settingsStore.tr('scSendFile')}
    </button>

    <button
      type="button"
      class="vcam-ctrl"
      title={settingsStore.tr('scShortcutsTitle')}
      onclick={() => appStore.handleScreenTool(serial, 'shortcuts')}
    >
      <svg class="ico"><use href="#i-keyboard"/></svg>{settingsStore.tr('scShortcuts')}
    </button>
  </div>

  <div class="vcam-bar-tip">
    {isRecording ? settingsStore.tr('scTipRecording') : settingsStore.tr('scTipDrop')}
  </div>
</div>
