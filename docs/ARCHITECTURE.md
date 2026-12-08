# Архитектура ISOCraft

Документ описывает внутреннюю архитектуру приложения **ISOCraft**, структуру frontend и backend (Rust workspace), 9-шаговый пайплайн сборки, полный IPC-контракт Tauri v2, систему восстановления после сбоев и модель безопасности.

---

## Содержание

- [1. Общая архитектура](#1-общая-архитектура)
- [2. Структура Backend (`src-tauri/`)](#2-структура-backend-src-tauri)
- [3. Структура Frontend (`src/`)](#3-структура-frontend-src)
- [4. 9-шаговый пайплайн сборки (`start_build`)](#4-9-шаговый-пайплайн-сборки-start_build)
- [5. Контракт IPC (Tauri Commands и Events)](#5-контракт-ipc-tauri-commands-и-events)
- [6. Хранение данных, кеширование и Crash Recovery](#6-хранение-данных-кеширование-и-crash-recovery)
- [7. Модель безопасности и границы доверия](#7-модель-безопасности-и-границы-доверия)

---

## 1. Общая архитектура

Бэкенд разделён на два Rust-крейта (Rust edition `2024`): GUI-оболочку **`isocraft`** (Tauri v2) и чистое тестируемое ядро **`isocraft-core`** без зависимостей от GUI и нативных диалогов. Фронтенд построен на **React 19**, **TypeScript**, **Tailwind CSS v4** и **Vite 8**.

```mermaid
flowchart LR
  UI["React 19 + TypeScript UI"] -->|"invoke (36 IPC commands)"| CMD["isocraft: commands.rs & pipeline/"]
  CMD -->|"emit (6 events)"| UI
  CMD --> CORE["isocraft-core (27 modules)"]
  CORE -->|"CLI / ProcessGuard"| TOOLS["dism.exe / pnputil.exe / wimlib-imagex / xorriso / oscdimg / curl / tar / powershell"]
  CORE -->|"Win32 API"| WIN["RegLoadKeyW / NtDeleteKey / WinVerifyTrust / JobObjects / winsqlite3"]
```

---

## 2. Структура Backend (`src-tauri/`)

### 2.1. Оболочка Tauri (`isocraft`, `src-tauri/src/`)

| Файл | Назначение |
| :--- | :--- |
| `main.rs` | Точка входа бинарника Windows (`isocraft_lib::run()`). |
| `lib.rs` | Инициализация `AppState`, WebView2 (`webview_user_data_dir()`, `enable_clipboard_access()`, отключение стандартного контекстного меню через `SetAreDefaultContextMenusEnabled(false)`), восстановление и сохранение геометрии окна (`windowWidth`, `windowHeight`, `windowMaximized`; по умолчанию `1120×740`, минимум `920×620`), перехват `WindowEvent::CloseRequested` при занятом `ProcessGuard` и завершение `background_process_guard` при выходе, регистрация **36 IPC-команд**. |
| `state.rs` | `AppState` (`settings`, `settings_io_lock`, `logger`, `process_guard`, `background_process_guard`, `winget_index_lock`, `cached_host_drivers`), `BuildConfig`, `BuildProgressEvent`, `AppsBuildPlan`, `FeaturesBuildPlan`, маппинг прогресса `log_with_progress` (`ProgressTool::Dism` / `Wimlib`), `apply_window_theme`, `cleanup_session_dir_if_clean` (`spawn_blocking`). |
| `commands.rs` | Обработчики `#[tauri::command]` (33 асинхронных `async fn`, выносящих блокирующие операции в `spawn_blocking`, и 3 синхронных: `get_settings`, `get_logs`, `log_frontend_error`), возвращающие `Result<T, ApiError>` (кроме непадающих `get_logs` и `log_frontend_error`), плюс экспорт диагностики и управление автообновлением (`tauri-plugin-updater`). |
| `pipeline/` (`mod.rs`, `preflight.rs`, `mounts.rs`, `steps.rs`) | Декомпозированный 9-шаговый пайплайн сборки: `preflight.rs` (`preflight_validate_build_config` и `paths_overlap_source`), `mounts.rs` (`ActiveBuildMounts` с единой точкой `/Commit` и гарантированным откатом `/Discard` при отмене/ошибке/панике), `steps.rs` (реализация шагов 1–9 и предварительная очистка остатков `iso_root`/`work` в `session_current`) и `mod.rs` (`run_build_pipeline`). |

### 2.2. Ядро (`isocraft-core`, `src-tauri/crates/core/src/`)

| Модуль | Ответственность |
| :--- | :--- |
| `error.rs` | Структурированный контракт ошибок `ApiError` (`{ code, params, raw, hint }`), перечисление `ErrorCode` (`camelCase` по всем доменным, preflight, XML, `.reg`, DISM-hint и системным ошибкам), `ErrorParam` (поддержка рекурсивных вложенных ошибок и массивов) и `CoreResult<T>`. |
| `env.rs` | Проверка elevated-прав администратора, поиск системных (`dism.exe`, `pnputil.exe`, `curl.exe`, `tar.exe`, `winsqlite3.dll`, `powershell.exe`, `explorer.exe`) и встроенных (`wimlib-imagex.exe`, `xorriso.exe`) утилит, поиск `oscdimg.exe` (проверка подписи вынесена в `authenticode.rs`), реэкспорт `strip_windows_verbatim_prefix` из `fs_utils.rs`, проверка свободного места (`< 40 ГБ`). |
| `storage.rs` | Подсчёт статистики и очистка подкаталогов `<workspace>\cache` и `<workspace>\downloads\updates` с проверкой чистоты `workspace_state.json` и синхронизацией через `winget_index_lock`. |
| `workspace_state.rs` | Атомарное отслеживание активных маунтов и загруженных оффлайн-кустов реестра в `workspace_state.json`, обнаружение «грязного» состояния при старте и очистка (`recover_workspace_async`). |
| `authenticode.rs` | Нативная проверка цифровой подписи Windows (`WinVerifyTrust` + проверка субъекта сертификата Microsoft для `.msu`/`.cab`/`.msix` и `oscdimg.exe`). |
| `http.rs` | Внутренний HTTPS-транспорт поверх `curl.exe` (`https_fetch_bounded`, `https_download_to_file`, `resolve_redirect_url`, `is_allowed_microsoft_host`, `TempPathGuard`), строгий allowlist хостов Microsoft, лимиты размера и асинхронный файловый I/O. |
| `settings.rs` | Чтение/атомарная запись `%LOCALAPPDATA%\ISOCraft\settings.json`, вычисление путей `app_data_root()` / `default_workspace_dir()` / `webview_user_data_dir()`, валидация `validate_workspace_dir`. |
| `fs_utils.rs` | Проверка симлинков/reparse-точек (`is_symlink_or_reparse`), зарезервированных имён Windows, UNC/device-путей (`is_unc_or_device_path`), снятие verbatim-префикса (`strip_windows_verbatim_prefix`), ограниченное чтение (`read_file_bounded`), отменяемое копирование (`copy_file_cancellable`, `copy_file_cancellable_with_buf`), атомарная запись/замена (`write_file_atomic`, `replace_file_atomic`, `prepare_file_for_overwrite`) и проверки вложенности (`is_path_strictly_within_dir`, `is_path_overlapping_dir`). |
| `process.rs` | `ProcessGuard` (`OperationKind`, генерации `BusyScope`, флаг отмены), Windows Job Objects (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), запуск CLI без окна (`CREATE_NO_WINDOW`) с построчным стримингом и принудительное завершение дерева процессов (`kill_process_tree` через ToolHelp). |
| `logger.rs` | Кольцевой буфер журнала сессии (`SessionLogger`, до 5000 записей), безопасное логирование критических ошибок UI (`log_frontend_error` с очисткой управляющих символов и лимитом 8 КБ) и экспорт диагностики (лог приложения + хвост `<workspace>\dism.log` до 256 КБ / 256 000 байт). |
| `image.rs` | Парсинг XML `wimlib-imagex info --xml` (`quick-xml`), автодекодирование UTF-16LE/BE/UTF-8, валидация клиентской Windows 11 x64 (`Client`, `x64`, `build >= 22000`), извлечение ISO через `Mount-DiskImage` (`extract_iso_and_export_edition` с пропуском `sources\install.*` и прямым экспортом выбранного индекса до размонтирования) и рекурсивное снятие `ReadOnly`. |
| `wim.rs` | Одноредакционный экспорт (`export_single_edition`), `mount_wim`/`unmount_wim` с журналированием в `workspace_state.json`, упаковка итогового образа (`WIM` или `ESD` с `--compress=LZMS --solid`), парсеры прогресса DISM и wimlib. |
| `iso.rs` | Валидация `autounattend.xml` (`quick-xml`, корневой элемент `<unattend>`, стек тегов, сбор `<settings pass="...">`), генерация `sources\ei.cfg`, сборка загрузочных ISO через `oscdimg.exe` или `xorriso.exe -as mkisofs` (конвертация путей `/cygdrive/<drive>/...`, dual El Torito + `-isohybrid-gpt-basdat`). |
| `dism.rs` | Загрузка каталога редакции (`ImageCatalog`: Appx, Features, Capabilities, Drivers, Services) через однократный RO-маунт в `<workspace>\cache\ro_inspect\mount` (для `.iso`/`.esd` — через временный `ro_temp.wim` с RAII-очисткой), единый PowerShell-запрос с маркерами обрамления JSON (`JSON_BEGIN_MARKER` / `JSON_END_MARKER`) и чтение оффлайн-служб из `SYSTEM` + `/Discard`; дисковый кеш `cache/catalog_<fnv1a64>.json` (`v4` с учётом `preferred_lang`, блокируется при нечистом `workspace_state.json`). |
| `services.rs` | Доменная модель оффлайн-служб Windows (`ServiceStartType`, уровни риска `Safe`/`Medium`/`High`/`Critical`, категории), обратный граф зависимостей (`requiredBy` с автоповышением риска зависимостей критических служб), безопасный `MuiResolver` (загрузка строк из `.mui` / бинарников образа с `LOAD_LIBRARY_AS_DATAFILE` и закрытием до размонтирования) и валидация `ServicesBuildPlan`. |
| `apps.rs` | Извлечение `PackageFamilyName`, словарь защищённых пакетов (`protected_appx_reason`), фильтрация зависимостей по архитектуре (`x64`/`neutral`), вызовы DISM `/Add-ProvisionedAppxPackage` и `/Remove-ProvisionedAppxPackage`. |
| `features.rs` | Включение (`/Enable-Feature`, `/All`, `/LimitAccess`, `/Source`) и отключение Optional Features; добавление (`/LimitAccess`, `/Source`) и удаление Capabilities. |
| `updates.rs` | Инспекция `.msu`/`.cab` и папок обновлений, сохранение пользовательского порядка очереди с группировкой смежных `.msu`/`.cab` до `30 000` символов командной строки (в т.ч. 24H2+ Checkpoint CU), расшифровка кодов ошибок DISM, `run_component_cleanup` (с безопасным пропуском `0x800f0806`). |
| `update_catalog.rs` | Поиск (`Search.aspx`), разбор диалогов (`DownloadDialog.aspx`), разрешение ссылок загрузки (`resolve_catalog_download_urls`) и HTTPS-only загрузка через `http.rs` (`https_fetch_bounded`, `https_download_to_file`; лимиты 10 МиБ HTML / 4 ГиБ файл), проверка allowlist хостов Microsoft и подписи Authenticode во временном `.part`-файле до переименования, маппинг билдов `21H2`..`26H2`. |
| `drivers.rs` | Сканирование `.inf` и директорий драйверов, инъекция в `install.wim` и `boot.wim` Index 2 (`/Recurse`, `/ForceUnsigned`), инспекция и экспорт драйверов текущего ПК (`Get-WindowsDriver -Online`, `pnputil.exe`, `DISM /Online /Export-Driver`), удаление OEM-драйверов образа (`DISM /Remove-Driver`). |
| `post_setup.rs` | Конструктор постустановки: валидация локальных установщиков/скриптов и `winget` ID, генерация `before_logon.cmd` + `SetupComplete.cmd` (Before Logon `SYSTEM`), `first_logon.ps1` (UTF-8 BOM) + `first_logon.cmd` (First Logon `User`), запись `RunOnce` в `NTUSER.DAT` и безопасное слияние `<FirstLogonCommands>` в `autounattend.xml`. |
| `reg_parser.rs` | Парсер `.reg` v5 / `REGEDIT4` (до 64 МБ; UTF-16LE/BE/UTF-8; переносы `\`, `@`, все типы кроме `REG_LINK`), маппинг веток (`CurrentControlSet`, `HKCU`, `HKCR`, `HKU\.DEFAULT`), проверка защищённых удалений (`is_protected_root_delete`) и dry-run предпросмотр (до 500 операций). |
| `registry.rs` | Нативная Win32 загрузка/выгрузка оффлайн-кустов (`SeBackupPrivilege`/`SeRestorePrivilege`, `RegLoadKeyW` под `ISOCRAFT_<pid>_<nonce>_<HIVE>` с поддержкой legacy `ISOCRAFT_<pid>_<HIVE>` при восстановлении, `REG_OPTION_BACKUP_RESTORE`, `NtDeleteKey`, `RegFlushKey`, `RegUnLoadKeyW`) и реэкспорт `is_protected_root_delete`. |
| `registry_services.rs` | Чтение параметров, зависимостей и локализуемых строк (`MuiResolver`) оффлайн-служб из куста `SYSTEM\ControlSetNNN\Services`, а также применение изменений `StartType` в рамках `step_services`. |
| `winget_catalog.rs` | Работа с каталогом Winget: загрузка и проверка `source2.msix` (`http.rs` + `authenticode.rs`), распаковка через `tar.exe`, локальный полнотекстовый поиск в `winget_index.db` (`winsqlite3.dll`) и поиск в Microsoft Store. |
| `files.rs` | Нормализация относительных путей назначения, защита системных путей в `install.wim` (включая `Users\Default\NTUSER.DAT.LOG*`/`.blf`/`.regtrans-ms`) и `iso_root` (включая `efi\boot\bootx64.efi`, `boot\bcd`, `efi\microsoft\boot\bcd`), защита от прохода через NTFS junctions (`check_target_no_reparse_escape`) и копирование с политиками `Overwrite`/`Skip`. |
| `preset.rs` | Сериализация/импорт JSON-пресетов (`schemaVersion: "1.0"`), блокировка UNC-путей и аудит отсутствующих локальных файлов/папок (`find_missing_preset_paths`). |

---

## 3. Структура Frontend (`src/`)

- **`src/App.tsx`** — тонкая оболочка (`App` + `AppShell`), монтирующая провайдеры контекстов, инициализирующая сторы, отображающая глобальные баннеры (`!isAdmin`, аварийное восстановление `hasDirtyWorkspace`) и сохраняющая посещённые экраны (`visitedSections`) без размонтирования со сбросом `scrollTop = 0`.
- **`src/contexts/`** — доменные React-контексты: `StudioSettingsContext.tsx` (настройки, `envStatus`, тема, язык, очистка и восстановление воркспейса), `ImageSessionContext.tsx` (открытый образ, редакция, каталог, запуск/отмена сборки, пресеты), `QueuesContext.tsx` (очереди всех разделов, бейджи и счётчики), `MainScrollContext.tsx` (ref скролл-контейнера для виртуализации).
- **`src/stores/`** — внешние сторы на базе `useSyncExternalStore`: `buildProgressStore.ts` (частые события `build-progress` без перерисовки оболочки) и `appUpdaterStore.ts` (фоновая проверка обновлений через 2.5 с после запуска с индикатором на кнопке «Настройки» и ручная установка).
- **`src/hooks/`** — `usePresetWorkflow.ts`, `useLogStore.ts` (подписка `listen("app-log")` строго до `invoke("get_logs")`, батчинг `100 мс`, дедупликация по `id` и лимит `2000` записей), `useFlipReorder.ts` (FLIP-анимация переупорядочивания), `useVariableVirtualList.ts` (`ResizeObserver` + prefix-sums + rAF scroll throttling).
- **`src/utils/`** — `buildPlan.ts` (маппер `buildPlanFromQueues` / `buildConfigFromQueues` с защитой `UNSAFE_KEYS`), `presetSerializer.ts`, `presetImporter.ts`, `presetRelinker.ts`, `format.ts` (`formatBytes`), `destinationValidation.ts` (клиентская проверка путей назначения и пресеты путей), `driverCategories.ts`, `win11Version.ts` (определение ветки Windows 11 по номеру билда), `backendErrors.ts` (типизированный маппер `localizeApiError` / `toBackendError` по `ErrorCode` и `params`, с рекурсивным переводом вложенных XML/REG ошибок и безопасным fallback на `raw`), `contextMenu.ts`, `id.ts`, `motion.ts` (`prefersReducedMotion`).
- **`src/types/studio.ts`** — единый TypeScript-контракт IPC-структур и пресетов.
- **`src/i18n/`** — конфигурация `i18next` (`index.ts`, `i18next.d.ts`) и словари `locales/{ru,en}.json`.
- **`src/components/`** — `Titlebar.tsx` (40px, переключатель `RU | EN`, цикл тем, индикатор обновления на кнопке настроек), `Sidebar.tsx` (220px, анимированные индикаторы и бейджи очередей) + `SidebarIcons.tsx`, `StatusBar.tsx` (48px), `LogDrawer.tsx` (виртуальный список логов с поиском и фильтром), `AppContextMenu.tsx` (кастомное контекстное меню для полей ввода и выделения), `FluentModal.tsx`, `FluentMotion.tsx`, `FluentSwitch.tsx`, ленивый `SettingsModal.tsx` (с секциями `settings/{WorkspaceSettingsSection,ToolsStatusSection,AppUpdatesSection,StorageSection}`), `CloseGuardModal.tsx`, `ConfirmResetModal.tsx` (подтверждение сброса очередей при смене образа/редакции), `ErrorBoundary.tsx` (с отправкой стека падения через `log_frontend_error`), а также переиспользуемые примитивы `ui/{AlertBanner,ConfirmDialog,FluentButton,FluentSelect,LoadingStateCard,SearchInput}`.
- **`src/components/screens/`** — 10 экранов приложения (`ImageScreen`, `AppsScreen` + `AddAppxModal`, `FeaturesScreen`, `ServicesScreen`, `UpdatesScreen` + ленивый `CatalogModal`, `DriversScreen` + `DriverInfoContent` + ленивый `ExportHostDriversModal`, `RegistryScreen`, `FilesScreen`, `PostSetupScreen` + ленивые `AddWingetModal` / `PostSetupPreviewModal`, `BuildScreen` + `build/BuildSummaryCard`, `build/BuildProgressCard`, `build/MissingPresetPathsCard`) и `ScreenShell.tsx`.
- **Сборка и дизайн-токены (`vite.config.ts`, `src/index.css`):** бандлинг Vite 8 настраивается в [`vite.config.ts`](../vite.config.ts) (`rolldownOptions.output.codeSplitting` для выделения вендорных чанков `react-vendor`, `i18n-vendor`, `icons-vendor`, `tauri-vendor`). Светлая и тёмная темы реализуются через **Tailwind CSS v4** (`@tailwindcss/vite`) и CSS-директивы (`@import "tailwindcss"`, `@custom-variant dark`, `@theme inline`, `@layer base`) в [`src/index.css`](../src/index.css) без отдельного `tailwind.config.js`. Токены с `-rgb` (`canvas`, `sidebar`, `surface`, `text-primary`, `text-secondary`, `accent`, `accent-hover`, `accent-fg`, `status-success`, `status-warning`, `status-danger`, `status-danger-fg`) поддерживают модификатор прозрачности Tailwind (`/opacity`), остальные (`subtle`, `border-subtle`, `status-*-bg`, `switch-off-*`) заданы как готовые цвета; там же определены Fluent motion-токены (`--motion-duration-*`, `--motion-ease-*`) и правила `@media (prefers-reduced-motion: reduce)`.

---

## 4. 9-шаговый пайплайн сборки (`start_build`)

### 4.1. Предсборочная проверка (`preflight_validate_build_config`)

До создания рабочей сессии проверяется:
1. Чистое состояние `workspace_state.json` (не повреждён, нет активных маунтов и загруженных кустов).
2. `selectedIndex >= 1`; исходный файл существует, не является UNC/device, симлинком и не находится внутри `session_current`.
3. Путь вывода не пуст, не является UNC/device, симлинком или существующим каталогом, не находится внутри `session_current` и не совпадает с исходным файлом (`paths_overlap_source`).
4. Если `target == "iso"`, исходник обязан быть `.iso`; при указании `autounattend.xml` (только для `target == "iso"`) выполняется XML-валидация.
5. Все каталоги `SxS`, имена Features/Capabilities, пакеты/зависимости/лицензии Appx, обновления, драйверы (включая `drivers.removePublishedNames`), службы (`validate_services_plan`), включённые `.reg`-файлы (с парсингом синтаксиса), правила раздела «Файлы» (правила с целью `isoRoot` проверяются только при `target == "iso"`) и задачи `postSetup` (`validate_post_setup_plan`, включая требование `target == "iso"` для `firstLogonMode == "autounattend"`) проходят валидацию.
6. Проверяется наличие `dism.exe`, `wimlib-imagex.exe` и (для `target == "iso"`) хотя бы одного из `oscdimg.exe` / `xorriso.exe`.

### 4.2. Схема выполнения и отката

```mermaid
flowchart TD
  Start["Preflight Validation"] --> Step1["Step 1: Prepare & Extract ISO (if ISO)"]
  Step1 --> Step2["Step 2: Export Single Edition (wimlib -> Index 1)"]
  Step2 --> NeedMount{"Any install.wim or boot.wim changes?"}
  NeedMount -- "Yes" --> Step3["Step 3: RW Mount (install.wim / boot.wim Index 2)"]
  NeedMount -- "No" --> Step9["Step 9: Package WIM/ESD & Build ISO"]
  Step3 --> Step4["Step 4: Features & Capabilities"]
  Step4 --> Step5["Step 5: Updates (.msu / .cab / folder)"]
  Step5 --> Step6["Step 6: Provisioned Appx / MSIX"]
  Step6 --> Step7["Step 7: Drivers (Remove OEM & Inject)"]
  Step7 --> Step8["Step 8: Cleanup, Services, Offline .reg, Custom Files & Post-Setup"]
  Step8 -- "OK" --> UnmountCommit["Step 9a: Unmount /Commit (boot -> install)"]
  Step8 -- "Error / Cancel" --> Rollback["Auto Rollback: Unmount /Discard"]
  UnmountCommit --> Step9
  Step9 --> Cleanup["Cleanup session_current (if clean)"]
```

### 4.3. Этапы, `phaseKey` и шкала прогресса

| Шаг | `phaseKey` | Прогресс | Операции |
| :---: | :--- | :---: | :--- |
| **1** | `step_prepare` | `5% – 16%` | Создание `session_current`. Если исходник `.iso`: через `extract_iso_and_export_edition` выполняется однократный `Mount-DiskImage` → копирование загрузочных и установочных файлов в `iso_root` (пропуская `sources\install.*`) → `clear_readonly_recursive` → прямой `wimlib-imagex export` выбранного индекса в `work\install.wim` (до размонтирования). |
| **2** | `step_export_edition` | `16% – 26%` | Для `.wim` / `.esd` — `export_single_edition` (`wimlib-imagex export` выбранного индекса в `work\install.wim`, становится `Index 1`). Для `.iso` шаг выполняется в рамках однократного маунта из шага 1 с последующим `Dismount-DiskImage`. |
| **3** | `step_mount_rw` | `26% – 34%` | Условное RW-монтирование `work\install.wim` в `mount_install` и (если `target == "iso"` и есть драйверы для Setup) `iso_root\sources\boot.wim` (**Index 2**) в `mount_boot` с записью в `workspace_state.json`. |
| **4** | `step_features` | `34% – 46%` | Optional Features (`/All`, автоподстановка `iso_root\sources\sxs` или пользовательского пути `sxs`) и Capabilities (`/LimitAccess`). Выполняется до обновлений для консистентности CBS. |
| **5** | `step_updates` | `46% – 58%` | Интеграция папок (цепочка 24H2+ Checkpoint CU → Target CU) и батча `.msu`/`.cab` через `DISM /Add-Package`. |
| **6** | `step_appx` | `58% – 66%` | Чтение актуальных имён пакетов в смонтированном образе (резолв `PackageFamilyName` → `PackageName`), удаление отмеченных и добавление новых AppX/MSIX с зависимостями, лицензией, `StubPackageOption` и `/Region:all`. |
| **7** | `step_drivers` | `66% – 72%` | Удаление отмеченных OEM-драйверов (`removePublishedNames` из `mount_install` через `DISM /Remove-Driver`), затем инъекция `.inf` / папок драйверов в `mount_install` и (если смонтирован) в `mount_boot`. |
| **8** | `step_cleanup`, `step_services`, `step_registry`, `step_files`, `step_post_setup` | `72% – 78%` | Опциональный `StartComponentCleanup` (при `0x800f0806` пропускается с предупреждением); нативное применение изменений служб в `SYSTEM\ControlSetNNN\Services` и `.reg`-файлов с обязательной выгрузкой кустов (`RegFlushKey` + `RegUnLoadKeyW`); копирование пользовательских файлов и генерация Post-Setup в `mount_install`. При ошибке шагов 4–8 выполняется `/Discard`. |
| **9** | `step_unmount_commit`, `step_finalize`, `step_files_iso`, `step_done` | `78% – 100%` | `Unmount-Image /Commit` (`step_unmount_commit`, `78% – 85%`: сначала `boot.wim`, затем `install.wim`; при сбое коммита `boot.wim` для `install.wim` делается `/Discard`); упаковка `install.wim` / `install.esd` (`step_finalize`, `85% – 94%` для `iso` или `85% – 99%` для `image`, с `skip_recompress_wim`, если RW-маунт не выполнялся); при `target == "iso"` — копирование файлов для `iso_root` (`step_files_iso`, `94%`), слияние `<FirstLogonCommands>` в `autounattend.xml` (если `firstLogonMode == "autounattend"`), встраивание `autounattend.xml` и `sources\ei.cfg`, сборка ISO (`oscdimg.exe` или `xorriso.exe`); завершение (`step_done`, `100%`). |

---

## 5. Контракт IPC (Tauri Commands и Events)

### 5.1. Команды (`invoke`), зарегистрированные в `src-tauri/src/lib.rs` (36 команд)

Эксклюзивные операции защищены через `ProcessGuard::try_enter_busy_for(OperationKind)` — параллельный запуск двух тяжёлых операций блокируется. Все фаллибильные IPC-команды возвращают структурированный `Result<T, ApiError>` (непадающие синхронные `get_logs -> Vec<LogEntry>` и `log_frontend_error -> ()` возвращают значение напрямую).

| Группа | Команда | `OperationKind` | Назначение |
| :--- | :--- | :---: | :--- |
| **Окружение и настройки** | `check_environment` | — | Проверка прав администратора, статуса утилит (`dism`, `wimlib`, `xorriso`, `oscdimg`), свободного места и `workspace_state.json`. |
| | `get_settings` | — | Чтение текущего состояния `AppSettings`. |
| | `save_settings` | — | Валидация `workspaceDir` и `oscdimgPath`, сериализованное через `settings_io_lock` сохранение `settings.json` и применение темы окна (запрещает смену `workspaceDir` при занятом `ProcessGuard`). |
| | `set_app_theme` | — | Переключение темы окна (`light` \| `dark` \| `system`) с сохранением в `settings.json`. |
| | `get_workspace_storage_stats` | — | Подсчёт размера и числа файлов в `<workspace>\cache` и `<workspace>\downloads\updates`. |
| | `clear_workspace_storage` | `StorageClear` | Очистка `"cache"` или `"downloads"` (блокируется при грязном `workspace_state.json`). |
| | `get_logs` | — | Снимок всех накопленных записей `SessionLogger`. |
| | `log_frontend_error` | — | Запись критических ошибок UI (`ErrorBoundary`) в `SessionLogger` (с очисткой управляющих символов и лимитом до 8 КБ). |
| | `export_diagnostics` | — | Сохранение объединённого отчёта (лог приложения + хвост `dism.log`). |
| **Инспекция и сканирование** | `inspect_image` | `ImageInspect` | Инспекция `.iso`/`.wim`/`.esd` через `wimlib-imagex info --xml`, фильтрация клиентской Windows 11 x64. |
| | `load_image_catalog` | `CatalogLoad` | Загрузка/кеширование каталога редакции (Appx, Features, Capabilities, Drivers, Services) с однократным RO-маунтом при промахе кеша. |
| | `scan_appx_dependencies` | — | Фильтрация зависимостей AppX/MSIX по архитектуре (`x64`/`neutral` допускаются, `x86`/`arm64` отсеиваются). |
| | `scan_update_path` | — | Подсчёт `.msu`/`.cab` пакетов и размера файла или папки. |
| | `scan_driver_folder` | — | Подсчёт `.inf` файлов, примеров имён и размера папки/файла драйвера. |
| | `list_host_drivers` | `DriverExport` | Получение списка сторонних OEM-драйверов текущего ПК (`Get-WindowsDriver -Online`). |
| | `export_host_drivers` | `DriverExport` | Экспорт выбранных или всех драйверов текущего ПК (`pnputil.exe` / `DISM /Online /Export-Driver`) с опциональным выделением `Storage`/`NVMe`. |
| | `cancel_driver_export` | — | Отмена активного экспорта драйверов текущего ПК (`OperationKind::DriverExport`). |
| | `scan_custom_file_path` | — | Инспекция файла или папки для очереди раздела «Файлы». |
| | `scan_post_setup_file` | — | Проверка и классификация локального файла постустановки (`.exe`/`.msi`/`.ps1`/`.cmd`/`.bat`). |
| | `preview_post_setup` | — | Предпросмотр сгенерированных скриптов постустановки, записи `RunOnce` и фрагмента `autounattend.xml`. |
| | `search_winget_packages` | — | Локальный поиск в `winget_index.db` и онлайн-поиск в Microsoft Store (`winget_catalog.rs`, отменяемый `background_process_guard`). |
| | `preview_reg_file` | — | Dry-run парсинг `.reg` (затрагиваемые кусты, счётчики set/delete, операции, предупреждения, ошибки). |
| | `validate_autounattend` | — | XML-проверка `autounattend.xml` (корневой `<unattend>`, стек тегов, список `passes`). |
| **Microsoft Update Catalog** | `search_update_catalog` | — | Поиск обновлений в `Search.aspx` с опциональным фильтром клиентской Windows 11 x64 (`background_process_guard`). |
| | `download_catalog_update` | `CatalogDownload` | Разрешение прямых ссылок (`DownloadDialog.aspx`), проверка хоста и Authenticode, загрузка в `<workspace>\downloads\updates`. |
| | `cancel_catalog_download` | — | Отмена активного `OperationKind::CatalogDownload` и завершение `curl.exe`. |
| **Пресеты и внешние действия** | `export_preset` | — | Сериализация `StudioPreset` (`schemaVersion: "1.0"`) на диск. |
| | `import_preset` | — | Загрузка и валидация пресета + аудит отсутствующих локальных путей (`PresetImportResult`). |
| | `open_external_url` | — | Открытие в браузере через `explorer.exe` только ссылок из белого списка `ALLOWED_EXTERNAL_URLS`. |
| | `reveal_in_explorer` | — | Выделение существующего файла/папки результата в Проводнике (`explorer.exe /select,"..."`). |
| **Обновления приложения** | `check_app_update` | — | Проверка наличия подписанного обновления через `tauri-plugin-updater`. |
| | `install_app_update` | `AppUpdate` | Проверка чистоты `workspace_state.json`, скачивание подписанного обновления, установка и `app.restart()`. |
| **Пайплайн и восстановление** | `start_build` | `Build` | Запуск 9-шагового пайплайна `run_build_pipeline`. |
| | `cancel_build` | — | Запрос отмены, убийство дочерних процессов и ожидание отката `/Discard` (до 30 с) с автозапуском восстановления при необходимости. |
| | `recover_workspace` | `Recovery` | Принудительная выгрузка кустов `ISOCRAFT_*`, `/Discard` маунтов, `DISM /Cleanup-Wim` и очистка `session_current`. |
| | `force_cancel_and_close` | — | Принудительное завершение активных операций (таймаут 10 с), откат грязного состояния и `app.exit(0)`. |

### 5.2. События (`listen`, 6 каналов)

| Событие | Тип payload | Назначение |
| :--- | :--- | :--- |
| `app-log` | `LogEntry` | Потоковая доставка записей лога бэкенда и CLI в `useLogStore`. |
| `build-progress` | `BuildProgressEvent` | Шаг (`1..9`), `totalSteps`, `phaseKey`, `percent` (`0..100`) и текстовое сообщение. |
| `catalog-download-progress` | `CatalogDownloadProgress` | Прогресс загрузки файлов из Microsoft Update Catalog (`fileIndex`, `totalFiles`, `downloadedBytes`, `totalBytes`, `percent`). |
| `driver-export-progress` | `DriverExportProgress` | Прогресс экспорта драйверов с текущего ПК (`current`, `total`, `driverName`). |
| `app-update-progress` | `AppUpdateProgress` | Этапы загрузки обновления приложения (`event`: `"started" \| "progress" \| "finished"`, `downloadedBytes`, `totalBytes`, `percent`). |
| `close-requested-while-busy` | `()` | Уведомление фронтенда о попытке закрытия окна при занятом `ProcessGuard` для показа `CloseGuardModal`. |

---

## 6. Хранение данных, кеширование и Crash Recovery

Структура каталогов в `%LOCALAPPDATA%\ISOCraft\`:

```text
%LOCALAPPDATA%\ISOCraft\
├── settings.json                     # AppSettings (атомарная запись write_file_atomic)
├── WebView2\                         # Изолированный профиль WebView2 под UAC
└── work\                             # Рабочая директория по умолчанию (переносится в Настройках)
    ├── cache\
    │   ├── catalog_<fnv1a64>.json    # Кеш каталога редакции (ключ: path|size|mtime|index|lang|v4)
    │   ├── winget_index.db           # Локальный SQLite-индекс Winget (TTL 24 ч)
    │   └── winget_index_meta.json    # Метаданные актуальности индекса Winget
    ├── downloads\updates\            # Скачанные .msu/.cab из Microsoft Update Catalog
    ├── exports\drivers\              # Каталог по умолчанию для экспорта драйверов текущего ПК
    ├── dism.log                      # Лог DISM текущей рабочей директории
    ├── workspace_state.json          # Активные точки монтирования и временные кусты реестра
    └── session_current\              # Временная папка активной сессии (iso_root, work, mount_install, mount_boot)
```

- **Отслеживание грязного состояния (`workspace_state.json`):** перед монтированием WIM и перед `RegLoadKeyW` запись атомарно фиксируется в `workspace_state.json`; файл удаляется автоматически, когда списки `activeMounts` и `loadedHives` пусты. Если при старте `check_environment` видит непустой или повреждённый JSON, фронтенд показывает баннер аварийного восстановления.
- **Процедура `recover_workspace_async`:** выгружает остаточные временные кусты `HKLM\ISOCRAFT_*` (`RegUnLoadKeyW`), сверяет зафиксированные в `workspace_state.json` пути со списком активных маунтов `dism /Get-MountedImageInfo` (отказываясь размонтировать пути вне `workspace_dir`), размонтирует их с `/Discard`, выполняет `dism /Cleanup-Wim`, перепроверяет остаточные маунты и сбрасывает `workspace_state.json`. Когда состояние становится чистым, `cleanup_session_dir_if_clean` удаляет `session_current`.

---

## 7. Модель безопасности и границы доверия

1. **Изоляция привилегий и WebView:**
   - Манифест `requireAdministrator`, `PerMonitorV2`, `Common-Controls` v6; WebView2 хранит данные отдельно в `%LOCALAPPDATA%\ISOCraft\WebView2`.
   - Минимальные права в [`src-tauri/capabilities/default.json`](../src-tauri/capabilities/default.json) (только `core:app:allow-version`, события, управление окном и диалоги open/save) и строгий CSP в [`src-tauri/tauri.conf.json`](../src-tauri/tauri.conf.json).
2. **Контроль дочерних процессов и генерации скриптов (`ProcessGuard`, `post_setup.rs`):**
   - Каждый запуск CLI-утилиты привязывается к Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) с резервным отслеживанием PID и завершением всего дерева процессов (`kill_process_tree`) при отмене или принудительном выходе.
   - Пользовательские пути передаются в PowerShell строго через переменные окружения (`run_powershell_script_with_env` / `$env:ISOCRAFT_TARGET_PATH`), исключая подстановку в текст скрипта.
   - Аргументы установщиков/скриптов и Winget (`item.args` в `post_setup.rs`) экранируются и токенизируются без сырой shell/PowerShell-интерполяции (передача `@extraArgs` массивом литералов в одинарных кавычках в `first_logon.ps1`).
3. **Защита файловой системы и путей:**
   - В `preflight_validate_build_config`, `settings.rs`, `files.rs` и `preset.rs` отклоняются UNC-пути, пути устройств Windows (`\\.\...`), символические ссылки и NTFS reparse-точки; `validate_workspace_dir` также проверяет всю цепочку предков на reparse-точки и запрещает корни и подкаталоги `ProgramFiles`/`ProgramData` и системного каталога Windows.
   - При копировании в смонтированный `install.wim` проверяется каждый промежуточный каталог (`check_target_no_reparse_escape`), чтобы исключить выход наружу через compatibility junctions (например, `Users\All Users`), а также блокируется перезапись системных кустов и файлов загрузчика.
4. **Безопасность оффлайн-реестра:**
   - Нативная работа через Win32 API под уникальными именами `ISOCRAFT_<pid>_<nonce>_<HIVE>` (с поддержкой legacy `ISOCRAFT_<pid>_<HIVE>` при восстановлении), запретом `REG_LINK` (`hex(6)`) и защитой корней кустов, `SOFTWARE\Classes`, `SYSTEM\Select` и `SYSTEM\ControlSetNNN` от удаления.
5. **Сетевые границы и проверка подписей:**
   - Внешние переходы (`open_external_url`) ограничены 5 фиксированными URL в `ALLOWED_EXTERNAL_URLS`.
   - Microsoft Update Catalog и загрузка индекса Winget (`source2.msix`): принудительный `https://` (`--proto =https --proto-redir =https`, порт 443) через единый транспорт `http.rs` (`https_fetch_bounded` / `https_download_to_file`), лимиты размера (10 МиБ на HTML/JSON, 100 МиБ на `source2.msix` и 4 ГиБ на файл обновления), пошаговая проверка редиректов (до 5 переходов по allowlist хостов `*.microsoft.com` / `*.windowsupdate.com`) и обязательная проверка цифровой подписи Microsoft Authenticode (`WinVerifyTrust`) на временном файле до переименования.
   - Пользовательский `oscdimg.exe`: принимается только при прохождении `WinVerifyTrust` (подпись Microsoft) и расположении внутри `Program Files`, `Program Files (x86)` или `%SystemRoot%`.
   - Автообновления ISOCraft защищены Minisign-подписью (`requireSignedVersion: true` в `tauri.conf.json`) и блокируются при нечистом `workspace_state.json`.
