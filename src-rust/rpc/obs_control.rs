//! Implementação de `ObsControlHost` (obs-websocket v5) sobre o `AppEngine`.

#[allow(unused_imports)]
use super::*;

// ------------------------------------------------------------------ obs-websocket v5 Control Host

fn find_scene_index(
    scenes: &[Scene],
    scene_name: Option<&str>,
    scene_uuid: Option<&str>,
) -> Option<usize> {
    if let Some(uuid) = scene_uuid {
        if let Some(idx) = scenes.iter().position(|s| s.id == uuid) {
            return Some(idx);
        }
    }
    if let Some(name) = scene_name {
        if let Some(idx) = scenes
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(name) || s.id == name)
        {
            return Some(idx);
        }
    }
    None
}

fn find_channel_index(
    channels: &[AudioChannel],
    input_name: Option<&str>,
    input_uuid: Option<&str>,
) -> Option<usize> {
    if let Some(uuid) = input_uuid {
        if let Some(idx) = channels.iter().position(|c| c.id == uuid) {
            return Some(idx);
        }
    }
    if let Some(name) = input_name {
        if let Some(idx) = channels
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name) || c.id == name)
        {
            return Some(idx);
        }
    }
    None
}

fn canonical_hotkey_action(name: &str) -> Option<HotkeyAction> {
    let norm = name.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    match norm.as_str() {
        "toggle-mic-mute" | "togglemicmute" => Some(HotkeyAction::ToggleMicMute),
        "toggle-system-mute" | "togglesystemmute" => Some(HotkeyAction::ToggleSystemMute),
        "toggle-privacy-shield" | "toggleprivacyshield" => Some(HotkeyAction::TogglePrivacyShield),
        "save-replay-clip" | "savereplayclip" => Some(HotkeyAction::SaveReplayClip),
        "toggle-vertical-preview" | "toggleverticalpreview" => {
            Some(HotkeyAction::ToggleVerticalPreview)
        }
        "toggle-camera" | "togglecamera" => Some(HotkeyAction::ToggleCamera),
        _ => None,
    }
}

/// Nome sem separadores e em minúsculas, para comparar ids de atalho com o que o OBS envia.
fn normalize_hotkey_name(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

impl AppEngine {
    /// Publica o status do gravador após pausar ou retomar e converte o erro para o protocolo OBS.
    async fn finish_record_control(&self, res: Result<(), String>) -> ObsResult<()> {
        match res {
            Ok(()) => {
                let status = self.recorder_status_snapshot().await;
                self.emit_serializable("recorder:status", &status);
                Ok(())
            }
            Err(err) => {
                self.emit_serializable(
                    "recorder:notice",
                    &RecorderNotice {
                        message: err.clone(),
                        is_error: true,
                        path: String::new(),
                    },
                );
                Err(ObsRequestError::action_failed(err))
            }
        }
    }
}

impl ObsControlHost for AppEngine {
    fn video_settings(&self) -> crate::protocol::VideoSettings {
        self.store.snapshot().video
    }

    fn get_stats(&self) -> ObsFuture<'_, ObsResult<ObsStats>> {
        Box::pin(async move {
            let stats = self.collect_telemetry().await;
            Ok(ObsStats {
                active_fps: stats.compositor_fps as f64,
                average_frame_render_time: stats.render_ms_p95 as f64,
                cpu_usage: 0.0,
                memory_usage: 0.0,
                available_disk_space: 0.0,
                render_skipped_frames: stats.dropped_frames,
                render_total_frames: 0,
                output_skipped_frames: stats.dropped_frames,
                output_total_frames: 0,
            })
        })
    }

    fn get_hotkey_list(&self) -> ObsFuture<'_, ObsResult<Vec<String>>> {
        Box::pin(async move {
            Ok(self
                .store
                .snapshot()
                .hotkeys
                .entries()
                .into_iter()
                .map(|b| b.id)
                .collect())
        })
    }

    fn trigger_hotkey_by_name(&self, hotkey_name: String) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            // Aceita o id do atalho (ex.: `toggle-mic-mute`) e os aliases legados (`togglemicmute`).
            let wanted = normalize_hotkey_name(&hotkey_name);
            let legacy = canonical_hotkey_action(&hotkey_name).map(|a| a.as_str());
            let entries = self.store.snapshot().hotkeys.entries();
            let Some(binding) = entries
                .iter()
                .find(|b| normalize_hotkey_name(&b.id) == wanted || legacy == Some(b.id.as_str()))
            else {
                return Err(ObsRequestError::resource_not_found(format!(
                    "Unknown hotkey: {hotkey_name}"
                )));
            };
            // Dispara como um toque: pressionar e soltar (atalhos de disparo único ignoram o soltar).
            // Passa pelo mesmo canal do listener, então o engine executa (ou repassa à interface).
            for pressed in [true, false] {
                let _ = self.hotkey_tx.send(crate::hotkeys::HotkeyEvent {
                    id: binding.id.clone(),
                    pressed,
                });
            }
            Ok(())
        })
    }

    fn get_scene_list(&self) -> ObsFuture<'_, ObsResult<ObsSceneList>> {
        Box::pin(async move {
            let scenes_st = self.store.snapshot().scenes;
            let active = scenes_st
                .scenes
                .iter()
                .find(|s| s.id == scenes_st.active_scene_id);
            let preview = scenes_st
                .scenes
                .iter()
                .find(|s| s.id == scenes_st.preview_scene_id);
            let scenes = scenes_st
                .scenes
                .iter()
                .enumerate()
                .map(|(idx, s)| ObsSceneInfo {
                    scene_name: s.name.clone(),
                    scene_uuid: s.id.clone(),
                    scene_index: idx,
                })
                .collect();
            Ok(ObsSceneList {
                current_program_scene_name: active.map(|s| s.name.clone()),
                current_program_scene_uuid: active.map(|s| s.id.clone()),
                current_preview_scene_name: preview.map(|s| s.name.clone()),
                current_preview_scene_uuid: preview.map(|s| s.id.clone()),
                scenes,
            })
        })
    }

    fn set_current_program_scene(
        &self,
        scene_name: Option<String>,
        scene_uuid: Option<String>,
    ) -> ObsFuture<'_, ObsResult<ObsSceneInfo>> {
        Box::pin(async move {
            let scenes_st = self.store.snapshot().scenes;
            let Some(idx) = find_scene_index(
                &scenes_st.scenes,
                scene_name.as_deref(),
                scene_uuid.as_deref(),
            ) else {
                return Err(ObsRequestError::resource_not_found("Scene not found"));
            };
            let sc = scenes_st.scenes[idx].clone();
            let _ = self
                .apply_settings_patch_internal(json!({
                    "scenes": { "activeSceneId": sc.id }
                }))
                .await;
            Ok(ObsSceneInfo {
                scene_name: sc.name,
                scene_uuid: sc.id,
                scene_index: idx,
            })
        })
    }

    fn set_current_preview_scene(
        &self,
        scene_name: Option<String>,
        scene_uuid: Option<String>,
    ) -> ObsFuture<'_, ObsResult<ObsSceneInfo>> {
        Box::pin(async move {
            let scenes_st = self.store.snapshot().scenes;
            if !scenes_st.studio_mode {
                return Err(ObsRequestError::studio_mode_not_active());
            }
            let Some(idx) = find_scene_index(
                &scenes_st.scenes,
                scene_name.as_deref(),
                scene_uuid.as_deref(),
            ) else {
                return Err(ObsRequestError::resource_not_found("Scene not found"));
            };
            let sc = scenes_st.scenes[idx].clone();
            let _ = self
                .apply_settings_patch_internal(json!({
                    "scenes": { "previewSceneId": sc.id }
                }))
                .await;
            Ok(ObsSceneInfo {
                scene_name: sc.name,
                scene_uuid: sc.id,
                scene_index: idx,
            })
        })
    }

    fn get_studio_mode_enabled(&self) -> ObsFuture<'_, ObsResult<bool>> {
        Box::pin(async move { Ok(self.store.snapshot().scenes.studio_mode) })
    }

    fn set_studio_mode_enabled(&self, enabled: bool) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let _ = self
                .apply_settings_patch_internal(json!({
                    "scenes": { "studioMode": enabled }
                }))
                .await;
            Ok(())
        })
    }

    fn trigger_studio_mode_transition(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let scenes_st = self.store.snapshot().scenes;
            if !scenes_st.studio_mode {
                return Err(ObsRequestError::studio_mode_not_active());
            }
            if !scenes_st.preview_scene_id.is_empty()
                && scenes_st.preview_scene_id != scenes_st.active_scene_id
            {
                let _ = self
                    .apply_settings_patch_internal(json!({
                        "scenes": {
                            "activeSceneId": scenes_st.preview_scene_id,
                            "previewSceneId": scenes_st.active_scene_id,
                        }
                    }))
                    .await;
            }
            Ok(())
        })
    }

    fn get_scene_item_list(
        &self,
        scene_name: Option<String>,
        scene_uuid: Option<String>,
    ) -> ObsFuture<'_, ObsResult<Vec<ObsSceneItemInfo>>> {
        Box::pin(async move {
            let scenes_st = self.store.snapshot().scenes;
            let Some(idx) = find_scene_index(
                &scenes_st.scenes,
                scene_name.as_deref(),
                scene_uuid.as_deref(),
            ) else {
                return Err(ObsRequestError::resource_not_found("Scene not found"));
            };
            let sc = &scenes_st.scenes[idx];
            let items = sc
                .items
                .iter()
                .enumerate()
                .map(|(i, item)| ObsSceneItemInfo {
                    scene_item_id: (i + 1) as i64,
                    scene_item_index: i,
                    source_name: item.name.clone(),
                    source_uuid: item.id.clone(),
                    source_type: "OBS_SOURCE_TYPE_INPUT".to_string(),
                    input_kind: Some(source_type_to_obs_input_kind(item.source_type).to_string()),
                    scene_item_enabled: item.visible,
                    scene_item_locked: item.locked,
                })
                .collect();
            Ok(items)
        })
    }

    fn set_scene_item_enabled(
        &self,
        scene_name: Option<String>,
        scene_uuid: Option<String>,
        scene_item_id: i64,
        enabled: bool,
    ) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let mut scenes = self.store.snapshot().scenes.scenes;
            let Some(s_idx) =
                find_scene_index(&scenes, scene_name.as_deref(), scene_uuid.as_deref())
            else {
                return Err(ObsRequestError::resource_not_found("Scene not found"));
            };
            if scene_item_id < 1 {
                return Err(ObsRequestError::out_of_range("sceneItemId must be >= 1"));
            }
            let item_idx = (scene_item_id - 1) as usize;
            let Some(item) = scenes[s_idx].items.get_mut(item_idx) else {
                return Err(ObsRequestError::resource_not_found("Scene item not found"));
            };
            item.visible = enabled;
            let _ = self
                .apply_settings_patch_internal(json!({ "scenes": { "scenes": scenes } }))
                .await;
            Ok(())
        })
    }

    fn get_current_scene_transition(&self) -> ObsFuture<'_, ObsResult<ObsCurrentTransition>> {
        Box::pin(async move {
            let scenes_st = self.store.snapshot().scenes;
            let (name, kind, uuid, fixed) = transition_type_metadata(scenes_st.transition_type);
            Ok(ObsCurrentTransition {
                transition_name: name.to_string(),
                transition_uuid: uuid.to_string(),
                transition_kind: kind.to_string(),
                transition_fixed: fixed,
                transition_duration: if fixed {
                    None
                } else {
                    Some(scenes_st.transition_duration_ms)
                },
                transition_configurable: !fixed,
            })
        })
    }

    fn set_current_scene_transition(
        &self,
        transition_name: String,
    ) -> ObsFuture<'_, ObsResult<ObsCurrentTransition>> {
        Box::pin(async move {
            let Some(t) = obs_name_to_transition_type(&transition_name) else {
                return Err(ObsRequestError::resource_not_found(format!(
                    "Unknown transition: {transition_name}"
                )));
            };
            let (_, next) = self
                .apply_settings_patch_internal(json!({
                    "scenes": { "transitionType": t }
                }))
                .await;
            let (name, kind, uuid, fixed) = transition_type_metadata(next.scenes.transition_type);
            Ok(ObsCurrentTransition {
                transition_name: name.to_string(),
                transition_uuid: uuid.to_string(),
                transition_kind: kind.to_string(),
                transition_fixed: fixed,
                transition_duration: if fixed {
                    None
                } else {
                    Some(next.scenes.transition_duration_ms)
                },
                transition_configurable: !fixed,
            })
        })
    }

    fn set_current_scene_transition_duration(
        &self,
        duration_ms: u32,
    ) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            if !(50..=20_000).contains(&duration_ms) {
                return Err(ObsRequestError::out_of_range(
                    "transitionDuration must be between 50 and 20000 ms",
                ));
            }
            let _ = self
                .apply_settings_patch_internal(json!({
                    "scenes": { "transitionDurationMs": duration_ms }
                }))
                .await;
            Ok(())
        })
    }

    fn get_input_list(
        &self,
        input_kind: Option<String>,
    ) -> ObsFuture<'_, ObsResult<Vec<ObsInputInfo>>> {
        Box::pin(async move {
            let channels = self.store.snapshot().audio_mixer.channels;
            let list = channels
                .into_iter()
                .filter_map(|ch| {
                    let (kind, unversioned) = audio_channel_kind_to_obs_input_kind(ch.kind);
                    if let Some(ref filter) = input_kind {
                        if !filter.eq_ignore_ascii_case(kind)
                            && !filter.eq_ignore_ascii_case(unversioned)
                        {
                            return None;
                        }
                    }
                    Some(ObsInputInfo {
                        input_name: ch.name,
                        input_uuid: ch.id,
                        input_kind: kind.to_string(),
                        unversioned_input_kind: unversioned.to_string(),
                    })
                })
                .collect();
            Ok(list)
        })
    }

    fn get_input_mute(
        &self,
        input_name: Option<String>,
        input_uuid: Option<String>,
    ) -> ObsFuture<'_, ObsResult<bool>> {
        Box::pin(async move {
            let channels = self.store.snapshot().audio_mixer.channels;
            let Some(idx) =
                find_channel_index(&channels, input_name.as_deref(), input_uuid.as_deref())
            else {
                return Err(ObsRequestError::resource_not_found("Audio input not found"));
            };
            Ok(channels[idx].muted)
        })
    }

    fn set_input_mute(
        &self,
        input_name: Option<String>,
        input_uuid: Option<String>,
        muted: bool,
    ) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let mut channels = self.store.snapshot().audio_mixer.channels;
            let Some(idx) =
                find_channel_index(&channels, input_name.as_deref(), input_uuid.as_deref())
            else {
                return Err(ObsRequestError::resource_not_found("Audio input not found"));
            };
            channels[idx].muted = muted;
            let _ = self
                .apply_settings_patch_internal(json!({ "audioMixer": { "channels": channels } }))
                .await;
            Ok(())
        })
    }

    fn toggle_input_mute(
        &self,
        input_name: Option<String>,
        input_uuid: Option<String>,
    ) -> ObsFuture<'_, ObsResult<bool>> {
        Box::pin(async move {
            let mut channels = self.store.snapshot().audio_mixer.channels;
            let Some(idx) =
                find_channel_index(&channels, input_name.as_deref(), input_uuid.as_deref())
            else {
                return Err(ObsRequestError::resource_not_found("Audio input not found"));
            };
            let next_muted = !channels[idx].muted;
            channels[idx].muted = next_muted;
            let _ = self
                .apply_settings_patch_internal(json!({ "audioMixer": { "channels": channels } }))
                .await;
            Ok(next_muted)
        })
    }

    fn get_input_volume(
        &self,
        input_name: Option<String>,
        input_uuid: Option<String>,
    ) -> ObsFuture<'_, ObsResult<ObsInputVolume>> {
        Box::pin(async move {
            let channels = self.store.snapshot().audio_mixer.channels;
            let Some(idx) =
                find_channel_index(&channels, input_name.as_deref(), input_uuid.as_deref())
            else {
                return Err(ObsRequestError::resource_not_found("Audio input not found"));
            };
            Ok(ObsInputVolume::from_db(channels[idx].volume_db as f64))
        })
    }

    fn set_input_volume(
        &self,
        input_name: Option<String>,
        input_uuid: Option<String>,
        volume_db: f64,
    ) -> ObsFuture<'_, ObsResult<ObsInputVolume>> {
        Box::pin(async move {
            let mut channels = self.store.snapshot().audio_mixer.channels;
            let Some(idx) =
                find_channel_index(&channels, input_name.as_deref(), input_uuid.as_deref())
            else {
                return Err(ObsRequestError::resource_not_found("Audio input not found"));
            };
            let clamped = (volume_db as f32).clamp(MIN_DB, MAX_DB);
            channels[idx].volume_db = clamped;
            let _ = self
                .apply_settings_patch_internal(json!({ "audioMixer": { "channels": channels } }))
                .await;
            Ok(ObsInputVolume::from_db(clamped as f64))
        })
    }

    fn get_stream_status(&self) -> ObsFuture<'_, ObsResult<ObsStreamStatus>> {
        Box::pin(async move {
            let ms = self.multistream.lock().await;
            let st = ms.engine_status();
            let prog = ms.telemetry_snapshot();
            let (_, _, congestion) = ms.abr_summary();
            Ok(ObsStreamStatus {
                output_active: st.active,
                output_reconnecting: st.destinations.iter().any(|d| d.state == "reconnecting"),
                output_duration_ms: st
                    .destinations
                    .iter()
                    .map(|d| d.uptime_sec)
                    .max()
                    .unwrap_or(0)
                    .saturating_mul(1000),
                output_congestion: congestion as f64,
                output_bytes: st
                    .destinations
                    .iter()
                    .map(|d| d.bytes_sent)
                    .sum::<u64>()
                    .max(prog.total_size_bytes),
                output_skipped_frames: prog.dropped_frames,
                output_total_frames: 0,
            })
        })
    }

    fn start_stream(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            {
                let ms = self.multistream.lock().await;
                if ms.engine_status().active {
                    return Err(ObsRequestError::output_running("Stream is already active"));
                }
            }
            let settings = self.store.snapshot();
            let dests_with_keys: Vec<(Destination, Option<String>)> = settings
                .destinations
                .into_iter()
                .map(|d| {
                    let key = self.store.destination_stream_key(&d.id);
                    (d, key)
                })
                .collect();
            let res = self
                .multistream
                .lock()
                .await
                .start_destinations(
                    &dests_with_keys,
                    settings.video.clone(),
                    settings.ffmpeg_path,
                )
                .await;
            match res {
                Ok(status) => {
                    self.emit_serializable("multistream:status", &status);
                    Ok(())
                }
                Err(err) => Err(ObsRequestError::action_failed(err)),
            }
        })
    }

    fn stop_stream(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let status = {
                let mut ms = self.multistream.lock().await;
                if !ms.engine_status().active {
                    return Err(ObsRequestError::output_not_running("Stream is not active"));
                }
                let _ = ms.stop_async().await;
                ms.engine_status()
            };
            self.emit_serializable("multistream:status", &status);
            Ok(())
        })
    }

    fn get_record_status(&self) -> ObsFuture<'_, ObsResult<ObsRecordStatus>> {
        Box::pin(async move {
            let st = self.recorder_status_snapshot().await;
            Ok(ObsRecordStatus {
                output_active: st.recording,
                output_paused: st.paused,
                output_duration_ms: st.recordingDurationSec.saturating_mul(1000),
                output_bytes: 0,
                output_path: st.recordingPath,
            })
        })
    }

    fn pause_record(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let res = self.native_recorder.lock().await.pause().await;
            self.finish_record_control(res).await
        })
    }

    fn resume_record(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let res = self.native_recorder.lock().await.resume().await;
            self.finish_record_control(res).await
        })
    }

    fn start_record(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            if self.native_recorder.lock().await.is_active() {
                return Err(ObsRequestError::output_running(
                    "Recording is already active",
                ));
            }
            let cfg = self
                .native_recording_config()
                .await
                .map_err(ObsRequestError::action_failed)?;
            let res = self.native_recorder.lock().await.start(cfg).await;
            match res {
                Ok(_) => {
                    self.reconcile_audio_feeds().await;
                    let status = self.recorder_status_snapshot().await;
                    self.emit_serializable("recorder:status", &status);
                    Ok(())
                }
                Err(err) => {
                    self.emit_serializable(
                        "recorder:notice",
                        &RecorderNotice {
                            message: err.clone(),
                            is_error: true,
                            path: String::new(),
                        },
                    );
                    Err(ObsRequestError::action_failed(err))
                }
            }
        })
    }

    fn stop_record(&self) -> ObsFuture<'_, ObsResult<Option<String>>> {
        Box::pin(async move {
            // O lock é solto antes de esperar o FFmpeg finalizar (até 15 s).
            let session = self.native_recorder.lock().await.take_session();
            let Some(session) = session else {
                return Err(ObsRequestError::output_not_running(
                    "Recording is not active",
                ));
            };
            let path = session.path().to_path_buf();
            let status = self.recorder_status_snapshot().await;
            self.emit_serializable("recorder:status", &status);
            match session.finish().await {
                Ok(files) => {
                    let final_path = files.last().cloned().unwrap_or_else(|| path.clone());
                    let name = final_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let message = if files.len() > 1 {
                        format!("Gravação salva em {name} ({} arquivos)", files.len())
                    } else {
                        format!("Gravação salva em {name}")
                    };
                    self.emit_serializable(
                        "recorder:notice",
                        &RecorderNotice {
                            message,
                            is_error: false,
                            path: final_path.to_string_lossy().into_owned(),
                        },
                    );
                    let status = self.recorder_status_snapshot().await;
                    self.emit_serializable("recorder:status", &status);
                    Ok(Some(final_path.to_string_lossy().into_owned()))
                }
                Err(message) => {
                    self.emit_serializable(
                        "recorder:notice",
                        &RecorderNotice {
                            message: message.clone(),
                            is_error: true,
                            path: path.to_string_lossy().into_owned(),
                        },
                    );
                    Err(ObsRequestError::action_failed(message))
                }
            }
        })
    }

    fn get_replay_buffer_status(&self) -> ObsFuture<'_, ObsResult<ObsReplayBufferStatus>> {
        Box::pin(async move {
            let st = self
                .recorder
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .status();
            Ok(ObsReplayBufferStatus {
                output_active: st.replayBufferActive,
                last_saved_path: st.replaySavedPath,
            })
        })
    }

    fn start_replay_buffer(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let secs = self.store.snapshot().studio.replay_buffer_seconds;
            let st = {
                let mut rec = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
                if rec.status().replayBufferActive {
                    return Err(ObsRequestError::output_running(
                        "Replay buffer is already active",
                    ));
                }
                rec.set_replay_buffer(true, secs)
            };
            self.reconcile_native_replay().await;
            self.reconcile_audio_feeds().await;
            self.emit_serializable("recorder:status", &st);
            self.emit_obs_event(ObsEvent::ReplayBufferStateChanged {
                output_active: true,
                output_state: "OBS_WEBSOCKET_OUTPUT_STARTED".to_string(),
            });
            Ok(())
        })
    }

    fn stop_replay_buffer(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let secs = self.store.snapshot().studio.replay_buffer_seconds;
            let st = {
                let mut rec = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
                if !rec.status().replayBufferActive {
                    return Err(ObsRequestError::output_not_running(
                        "Replay buffer is not active",
                    ));
                }
                rec.set_replay_buffer(false, secs)
            };
            self.reconcile_native_replay().await;
            self.reconcile_audio_feeds().await;
            self.emit_serializable("recorder:status", &st);
            self.emit_obs_event(ObsEvent::ReplayBufferStateChanged {
                output_active: false,
                output_state: "OBS_WEBSOCKET_OUTPUT_STOPPED".to_string(),
            });
            Ok(())
        })
    }

    fn save_replay_buffer(&self) -> ObsFuture<'_, ObsResult<Option<String>>> {
        Box::pin(async move {
            let active = self
                .recorder
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .status()
                .replayBufferActive;
            if !active {
                return Err(ObsRequestError::output_not_running(
                    "Replay buffer is not active",
                ));
            }
            if let Some(res) = self.save_native_replay().await {
                let status = self.recorder_status_snapshot().await;
                self.emit_serializable("recorder:status", &status);
                return match res {
                    Ok(path) => Ok(Some(path.to_string_lossy().into_owned())),
                    Err(err) => Err(ObsRequestError::action_failed(err)),
                };
            }
            let save_res = self
                .recorder
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .save_replay_webm();
            match save_res {
                Ok((webm_path, _)) => {
                    let snap = self.store.snapshot();
                    let (ffmpeg, format) = (snap.ffmpeg_path, snap.recording.format);
                    let final_path = match remux_recording(webm_path, format, ffmpeg).await {
                        Ok(p) => p,
                        Err((p, message)) => {
                            self.emit_serializable(
                                "recorder:notice",
                                &RecorderNotice {
                                    message,
                                    is_error: true,
                                    path: p.to_string_lossy().into_owned(),
                                },
                            );
                            p
                        }
                    };
                    let status = {
                        let mut guard = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
                        guard.mark_saved_replay_path(final_path.clone());
                        guard.status()
                    };
                    self.emit_serializable("recorder:status", &status);
                    Ok(Some(final_path.to_string_lossy().into_owned()))
                }
                Err(err) => Err(ObsRequestError::action_failed(err)),
            }
        })
    }

    fn get_virtual_cam_status(&self) -> ObsFuture<'_, ObsResult<bool>> {
        Box::pin(async move {
            Ok(self
                .virtual_cam
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_active())
        })
    }

    fn start_virtual_cam(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let st = {
                let mut vcam = self.virtual_cam.lock().unwrap_or_else(|e| e.into_inner());
                if vcam.is_active() {
                    return Err(ObsRequestError::output_running(
                        "Virtual camera is already active",
                    ));
                }
                vcam.start(None)
            };
            self.emit_serializable("virtual-cam:status", &st);
            if st.active {
                Ok(())
            } else {
                Err(ObsRequestError::action_failed(st.error.unwrap_or_else(
                    || "Failed to start virtual camera".to_string(),
                )))
            }
        })
    }

    fn stop_virtual_cam(&self) -> ObsFuture<'_, ObsResult<()>> {
        Box::pin(async move {
            let st = {
                let mut vcam = self.virtual_cam.lock().unwrap_or_else(|e| e.into_inner());
                if !vcam.is_active() {
                    return Err(ObsRequestError::output_not_running(
                        "Virtual camera is not active",
                    ));
                }
                vcam.stop()
            };
            self.emit_serializable("virtual-cam:status", &st);
            Ok(())
        })
    }

    fn subscribe_events(&self) -> Option<broadcast::Receiver<ObsEvent>> {
        Some(self.obs_event_tx.subscribe())
    }
}
