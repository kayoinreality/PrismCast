//! Testes do importador do OBS. Usam os arquivos de `tests/fixtures/obs/` e nunca leem a
//! configuração real do usuário: as pastas do OBS são simuladas em um diretório temporário.

use super::*;
use crate::protocol::{AudioChannelKind, AudioMonitorMode, EncoderKind, EncoderProfile};
use serde_json::json;

const COLLECTION: &str = include_str!("../../tests/fixtures/obs/collection.json");
const BASIC_INI: &str = include_str!("../../tests/fixtures/obs/profile/basic.ini");
const STREAM_ENC: &str = include_str!("../../tests/fixtures/obs/profile/streamEncoder.json");
const REC_ENC: &str = include_str!("../../tests/fixtures/obs/profile/recordEncoder.json");
const SERVICE: &str = include_str!("../../tests/fixtures/obs/profile/service.json");

/// Sonda de imagem fake: só a moldura existe, com 800×450.
fn fake_probe(path: &str) -> Option<(u32, u32)> {
    (path == "/imgs/moldura.png").then_some((800, 450))
}

fn collection() -> CollectionImport {
    let json: Value = serde_json::from_str(COLLECTION).unwrap();
    import_collection_with(&json, (1920, 1080), &fake_probe)
}

fn item<'a>(scene: &'a Scene, name: &str) -> &'a SceneItem {
    scene
        .items
        .iter()
        .find(|i| i.name == name)
        .unwrap_or_else(|| panic!("item '{name}' ausente"))
}

fn main_scene(col: &CollectionImport) -> &Scene {
    col.scenes
        .iter()
        .find(|s| s.name == "Cena Principal")
        .unwrap()
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("prismcast-obs-{tag}-{}", Uuid::new_v4()));
    let basic = dir.join("basic");
    fs::create_dir_all(basic.join("scenes")).unwrap();
    fs::create_dir_all(basic.join("profiles/Stream Principal")).unwrap();
    fs::write(basic.join("scenes/Stream Principal.json"), COLLECTION).unwrap();
    fs::write(basic.join("profiles/Stream Principal/basic.ini"), BASIC_INI).unwrap();
    fs::write(
        basic.join("profiles/Stream Principal/streamEncoder.json"),
        STREAM_ENC,
    )
    .unwrap();
    fs::write(
        basic.join("profiles/Stream Principal/recordEncoder.json"),
        REC_ENC,
    )
    .unwrap();
    fs::write(
        basic.join("profiles/Stream Principal/service.json"),
        SERVICE,
    )
    .unwrap();
    dir
}

// ------------------------------------------------------------------ Localização

#[test]
fn encontra_pastas_do_obs_sem_tocar_na_casa_real() {
    let base = std::env::temp_dir().join(format!("prismcast-obs-find-{}", Uuid::new_v4()));
    let config = base.join("config");
    let home = base.join("home");
    fs::create_dir_all(config.join("obs-studio")).unwrap();
    fs::create_dir_all(home.join(".var/app/com.obsproject.Studio/config/obs-studio")).unwrap();

    let found = find_obs_config_dirs_in(Some(config.clone()), Some(home.clone()));
    assert_eq!(found.len(), 2);
    assert!(found[0].ends_with("config/obs-studio"));
    assert!(found[1].ends_with(".var/app/com.obsproject.Studio/config/obs-studio"));

    let none = find_obs_config_dirs_in(Some(base.join("nada")), None);
    assert!(none.is_empty());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn lista_coleções_e_perfis() {
    let root = temp_root("scan");
    let entry = scan_root(&root);
    assert_eq!(entry.collections, vec!["Stream Principal".to_string()]);
    assert_eq!(entry.profiles, vec!["Stream Principal".to_string()]);
    // A pasta `basic` escolhida diretamente também funciona.
    let direct = scan_root(&root.join("basic"));
    assert_eq!(direct.collections.len(), 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nomes_com_separador_são_recusados() {
    assert!(safe_name("../segredo").is_err());
    assert!(safe_name("a/b").is_err());
    assert!(safe_name("").is_err());
    assert_eq!(safe_name("Stream Principal").unwrap(), "Stream Principal");
}

// ------------------------------------------------------------------ Coleção

#[test]
fn cenas_ordem_programa_e_transições() {
    let col = collection();
    let names: Vec<&str> = col.scenes.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["Cena Principal", "Cena Secundária"]);
    let main = main_scene(&col);
    assert_eq!(col.current_scene_id.as_deref(), Some(main.id.as_str()));
    assert_eq!(
        col.transitions,
        vec![
            TransitionType::Fade,
            TransitionType::Cut,
            TransitionType::Stinger
        ]
    );
    assert_eq!(col.transition_type, Some(TransitionType::Fade));
    assert_eq!(col.transition_duration_ms, Some(500));
}

#[test]
fn webcam_com_escala_e_posição_normalizadas() {
    let col = collection();
    let main = main_scene(&col);
    let cam = item(main, "Webcam");
    assert_eq!(cam.source_type, SourceType::CameraInput);
    assert_eq!(cam.settings.device_label.as_deref(), Some("Webcam"));
    // pos (1440, 600) em canvas 1920×1080; escala 0,5 sobre o nativo (canvas base).
    assert!(close(cam.transform.x, 0.75), "x = {}", cam.transform.x);
    assert!(
        close(cam.transform.y, 600.0 / 1080.0),
        "y = {}",
        cam.transform.y
    );
    assert!(close(cam.transform.width, 0.5));
    assert!(close(cam.transform.height, 0.5));
    // Itens vão do topo para o fundo: o primeiro da lista fica na frente (z maior).
    assert_eq!(cam.transform.z_index, 7);
}

#[test]
fn filtros_de_chroma_e_correção_de_cor() {
    let col = collection();
    let cam = item(main_scene(&col), "Webcam");
    assert_eq!(cam.video_filters.len(), 2);
    match &cam.video_filters[0].kind {
        VideoFilterKind::ChromaKey {
            key_color,
            similarity,
            smoothness,
            spill,
        } => {
            assert_eq!(key_color, "#00ff00");
            assert!(close(*similarity, 0.4));
            assert!(close(*smoothness, 0.08));
            assert!(close(*spill, 0.1));
        }
        other => panic!("esperado chroma key, veio {other:?}"),
    }
    match &cam.video_filters[1].kind {
        VideoFilterKind::ColorCorrection {
            contrast,
            saturation,
            hue_shift,
            opacity,
            ..
        } => {
            assert!(close(*contrast, 0.125));
            assert!(close(*saturation, 0.2));
            assert!(close(*hue_shift, 10.0));
            assert!(close(*opacity, 1.0));
        }
        other => panic!("esperada correção de cor, veio {other:?}"),
    }
    assert!(col
        .warnings
        .iter()
        .any(|w| w.contains("hdr_filter") && w.contains("Webcam")));
}

#[test]
fn imagem_com_recorte_rotação_lut_e_blend() {
    let col = collection();
    let main = main_scene(&col);
    let moldura = item(main, "Moldura");
    assert_eq!(moldura.source_type, SourceType::ImageSource);
    assert_eq!(moldura.settings.path.as_deref(), Some("/imgs/moldura.png"));
    assert!(moldura.locked);
    assert_eq!(moldura.transform.blend_mode, BlendMode::Screen);
    assert!(close(moldura.transform.rotation_deg, 90.0));
    // Nativo 800×450, recorte esquerda 40 e topo 10 px -> 0,05 e 0,0222 do nativo.
    assert!(close(moldura.transform.crop_left.unwrap(), 0.05));
    assert!(close(moldura.transform.crop_top.unwrap(), 10.0 / 450.0));
    assert!(moldura.transform.crop_right.is_none());
    // Conteúdo recortado: 760×440 px. Gira 90° em torno de pos (100, 100): o canto superior
    // esquerdo sai em (-500, 260) px, ou seja, x = -500/1920 e y = 260/1080.
    assert!(close(moldura.transform.width, 760.0 / 1920.0));
    assert!(close(moldura.transform.height, 440.0 / 1080.0));
    assert!(
        close(moldura.transform.x, -500.0 / 1920.0),
        "x = {}",
        moldura.transform.x
    );
    assert!(
        close(moldura.transform.y, 260.0 / 1080.0),
        "y = {}",
        moldura.transform.y
    );
    match &moldura.video_filters[0].kind {
        VideoFilterKind::Lut { path, amount } => {
            assert_eq!(path, "/luts/teal.cube");
            assert!(close(*amount, 0.8));
        }
        other => panic!("esperado LUT, veio {other:?}"),
    }
}

#[test]
fn texto_lido_de_arquivo_com_contorno_e_cor() {
    let col = collection();
    let t = item(main_scene(&col), "Titulo");
    assert_eq!(t.source_type, SourceType::TextSource);
    assert_eq!(t.settings.text.as_deref(), Some("Texto antigo"));
    assert_eq!(t.settings.font_size, Some(72));
    assert_eq!(t.settings.color.as_deref(), Some("#ffffff"));
    assert_eq!(
        t.settings.extra.get("textFile").and_then(Value::as_str),
        Some("/textos/titulo.txt")
    );
    assert_eq!(t.settings.extra.get("outlineWidth"), Some(&json!(4.0)));
    assert_eq!(
        t.settings.extra.get("outlineColor").and_then(Value::as_str),
        Some("#000000")
    );
    assert_eq!(t.settings.extra.get("align"), Some(&json!("center")));
    assert!(col.warnings.iter().any(|w| w.contains("Arial")));
}

#[test]
fn mídia_com_loop_e_áudio_vinculado() {
    let col = collection();
    let intro = item(main_scene(&col), "Intro");
    assert_eq!(intro.source_type, SourceType::MediaSource);
    assert!(!intro.visible);
    assert_eq!(intro.settings.path.as_deref(), Some("/videos/intro.mp4"));
    assert_eq!(intro.settings.extra.get("loop"), Some(&json!(true)));
    assert_eq!(
        intro.settings.extra.get("closeWhenInactive"),
        Some(&json!(true))
    );
    assert_eq!(intro.settings.restart_on_show, Some(true));
    assert_eq!(
        intro.settings.audio_channel_id.as_deref(),
        Some("aud-u-media")
    );
}

#[test]
fn grupo_vira_grupo_com_membros_e_cena_aninhada_referencia_a_outra() {
    let col = collection();
    assert_eq!(col.groups, 1);
    let main = main_scene(&col);
    assert_eq!(main.groups.len(), 1);
    assert_eq!(main.groups[0].name, "Painel");
    let child = item(main, "Fundo");
    assert_eq!(child.group_id.as_deref(), Some(main.groups[0].id.as_str()));

    let nested = item(main, "Cena Secundária");
    assert_eq!(nested.source_type, SourceType::SceneSource);
    let secondary = col
        .scenes
        .iter()
        .find(|s| s.name == "Cena Secundária")
        .unwrap();
    assert_eq!(
        nested.settings.scene_id.as_deref(),
        Some(secondary.id.as_str())
    );
    // Escala 0,25 sobre o canvas base 1920 -> 480 px -> 0,25 do canvas.
    assert!(close(nested.transform.width, 0.25));
}

#[test]
fn caixa_de_limites_caber_dentro_com_alinhamento() {
    let col = collection();
    let fundo = item(
        col.scenes
            .iter()
            .find(|s| s.name == "Cena Secundária")
            .unwrap(),
        "Fundo",
    );
    assert_eq!(fundo.source_type, SourceType::ColorSource);
    assert_eq!(fundo.settings.color.as_deref(), Some("#333333"));
    // Nativo 1280×720 dentro de 960×540: fator 0,75 -> 960×540 px = 0,5 × 0,5 do canvas.
    assert!(close(fundo.transform.width, 0.5));
    assert!(close(fundo.transform.height, 0.5));
    assert!(close(fundo.transform.x, 0.0));
}

#[test]
fn navegador_captura_de_tela_e_avisos_de_seleção() {
    let col = collection();
    let main = main_scene(&col);
    let chat = item(main, "Chat");
    assert_eq!(chat.source_type, SourceType::BrowserSource);
    assert_eq!(
        chat.settings.url.as_deref(),
        Some("https://chat.exemplo.com/overlay")
    );
    assert_eq!(chat.settings.width, Some(400));
    assert_eq!(chat.settings.height, Some(800));
    assert_eq!(chat.settings.fps, Some(30));

    let tela = item(main, "Tela");
    assert_eq!(tela.source_type, SourceType::ScreenCapture);
    assert!(col.warnings.iter().any(|w| w.contains("selecione a tela")));
    assert!(col.warnings.iter().any(|w| w.contains("tamanho nativo")));
}

#[test]
fn áudio_mapeado_para_canais() {
    let col = collection();
    let by_id = |id: &str| col.audio_channels.iter().find(|c| c.id == id).unwrap();

    let mic = by_id("aud-u-mic");
    assert_eq!(mic.kind, AudioChannelKind::Mic);
    assert!(close(mic.volume_db, -6.0206));
    assert_eq!(mic.sync_offset_ms, 150);
    assert!(close(mic.balance, -0.5));
    assert!(mic.mono);
    assert_eq!(mic.tracks, 3);
    assert_eq!(mic.monitor, AudioMonitorMode::Monitor);
    assert!(close(mic.filters.gain_db, 3.0));
    assert_eq!(mic.device_id.as_deref(), Some("{0.0.1.00000000}.{abc-123}"));
    assert!(col
        .warnings
        .iter()
        .any(|w| w.contains("noise_suppress_filter")));

    let desk = by_id("aud-u-desk");
    assert_eq!(desk.kind, AudioChannelKind::Desktop);
    assert!(
        desk.device_id.is_none(),
        "device 'default' não vira id fixo"
    );
    assert_eq!(desk.tracks, 1);
    assert_eq!(desk.monitor, AudioMonitorMode::Off);
    assert!(close(desk.volume_db, 0.0));

    let media = by_id("aud-u-media");
    assert_eq!(media.kind, AudioChannelKind::Media);
    assert!(close(media.volume_db, 20.0 * 0.8f32.log10()));
}

#[test]
fn contagens_do_resumo() {
    let col = collection();
    assert_eq!(col.items, 9);
    assert_eq!(col.filters, 3);
    assert_eq!(col.audio_channels.len(), 3);
}

#[test]
fn abgr_converte_para_hex() {
    assert_eq!(abgr_to_hex(4_281_545_523), "#333333");
    assert_eq!(abgr_to_hex(-16_777_216), "#000000");
    assert_eq!(abgr_to_hex(0xFFFF_FFFF), "#ffffff");
}

#[test]
fn posicionamento_com_flip_e_align_direita_inferior() {
    let item = json!({
        "pos": { "x": 1920.0, "y": 1080.0 },
        "scale": { "x": -1.0, "y": 1.0 },
        "align": 10,
        "bounds_type": 0,
        "rot": 0.0
    });
    // Alinhado à direita/base: canto superior esquerdo = pos - tamanho.
    let p = place_item(&item, (960.0, 540.0), (1920.0, 1080.0));
    assert!(p.flip_x && !p.flip_y);
    assert!(close(p.w as f32, 0.5));
    assert!(close(p.x as f32, 0.5));
    assert!(close(p.y as f32, 0.5));
}

#[test]
fn limites_estica_é_avisado() {
    let item = json!({
        "pos": { "x": 0.0, "y": 0.0 },
        "scale": { "x": 1.0, "y": 1.0 },
        "align": 5,
        "bounds_type": 1,
        "bounds": { "x": 640.0, "y": 360.0 },
        "bounds_align": 0
    });
    let p = place_item(&item, (1920.0, 1080.0), (1920.0, 1080.0));
    assert!(p.bounds_stretch);
    assert!(close(p.w as f32, 640.0 / 1920.0));
}

#[test]
fn coleção_sem_fontes_não_quebra() {
    let json = json!({ "sources": [], "transitions": [] });
    let col = import_collection(&json, (1280, 720));
    assert!(col.scenes.is_empty());
    assert!(col.audio_channels.is_empty());
    assert!(col.transition_type.is_none());
}

#[test]
fn item_sem_fonte_e_fonte_desconhecida_viram_aviso() {
    let json = json!({
        "sources": [
            { "name": "Cena", "uuid": "c", "id": "scene", "settings": { "items": [
                { "name": "Fantasma", "source_uuid": "nao-existe" }
            ] } },
            { "name": "Exótica", "uuid": "x", "id": "random_thing_v9", "settings": {} }
        ]
    });
    let col = import_collection(&json, (1920, 1080));
    assert_eq!(col.scenes.len(), 1);
    assert!(col.scenes[0].items.is_empty());
    assert!(col.warnings.iter().any(|w| w.contains("Fantasma")));
}

// ------------------------------------------------------------------ Perfil

#[test]
fn ini_aceita_bom_crlf_e_comentários() {
    let text = "\u{feff}; comentário\r\n[Video]\r\nBaseCX=2560\r\n# outro\r\n[Audio]\r\nSampleRate=44100\r\n";
    let doc = IniDoc::parse(text);
    assert_eq!(doc.get("Video", "BaseCX"), Some("2560"));
    assert_eq!(doc.get("Audio", "SampleRate"), Some("44100"));
    assert_eq!(doc.get("Video", "Nada"), None);
}

#[test]
fn perfil_avançado_completo() {
    let stream: Value = serde_json::from_str(STREAM_ENC).unwrap();
    let rec: Value = serde_json::from_str(REC_ENC).unwrap();
    let service: Value = serde_json::from_str(SERVICE).unwrap();
    let p = import_profile(BASIC_INI, Some(&stream), Some(&rec), Some(&service));

    assert_eq!(p.base_canvas, (1920, 1080));
    let v = &p.settings["video"];
    assert_eq!(v["outputWidth"], json!(1280));
    assert_eq!(v["outputHeight"], json!(720));
    assert_eq!(v["fpsNum"], json!(60));
    assert_eq!(v["fpsDen"], json!(1));
    assert_eq!(
        v["scaleFilter"],
        serde_json::to_value(ScaleFilter::Lanczos).unwrap()
    );

    let a = &p.settings["audioOutput"];
    assert_eq!(a["sampleRate"], json!(48000));
    assert_eq!(
        a["channelLayout"],
        serde_json::to_value(ChannelLayout::Stereo).unwrap()
    );

    let se: EncoderSettings = serde_json::from_value(p.settings["streamEncoder"].clone()).unwrap();
    assert_eq!(se.kind, EncoderKind::Nvenc);
    assert_eq!(se.codec, EncoderCodec::H264);
    assert_eq!(se.rate_control, RateControl::Cbr);
    assert_eq!(se.bitrate_kbps, 6000);
    assert_eq!(se.keyint_sec, 2);
    assert_eq!(se.preset, EncoderPreset::Quality);
    assert_eq!(se.profile, EncoderProfile::High);
    assert_eq!(se.bframes, 2);

    let r = &p.settings["recording"];
    assert_eq!(r["useStreamEncoder"], json!(false));
    assert_eq!(
        r["format"],
        serde_json::to_value(RecordingFormat::Mkv).unwrap()
    );
    assert_eq!(r["audioTracks"], json!(3));
    let re: EncoderSettings = serde_json::from_value(r["encoder"].clone()).unwrap();
    assert_eq!(re.kind, EncoderKind::X264);
    assert_eq!(re.rate_control, RateControl::Cqp);
    assert_eq!(re.cq, 20);
    assert_eq!(re.keyint_sec, 4);
    assert_eq!(re.preset, EncoderPreset::Performance);
    assert_eq!(re.profile, EncoderProfile::Main);
    assert_eq!(re.bframes, 0);

    assert_eq!(
        p.settings["recordingDir"],
        json!("/home/user/Videos/PrismCast")
    );

    let d = p.destination.expect("destino RTMP");
    assert_eq!(d.platform, PlatformId::Custom);
    assert_eq!(d.server, "rtmp://ingest.exemplo.com/live");
    assert!(d.has_key && d.enabled);
    assert_eq!(d.bitrate_kbps, 6000);
    assert_eq!(p.stream_key.as_deref(), Some("live_123456_abcdef"));
    assert!(
        p.warnings.is_empty(),
        "avisos inesperados: {:?}",
        p.warnings
    );
}

#[test]
fn perfil_simples_com_fps_fracionário_e_sem_chave() {
    let ini = "[Video]\nBaseCX=1280\nBaseCY=720\nFPSType=2\nFPSNum=30000\nFPSDen=1001\n\
               [Output]\nMode=Simple\n[SimpleOutput]\nVBitrate=4500\nStreamEncoder=obs_x264\n\
               Preset=veryfast\nRecQuality=Lossless\nRecFormat2=fragmented_mp4\nFilePath=/v\n";
    let svc = json!({ "settings": { "server": "rtmp://a.example/live", "key": "" } });
    let p = import_profile(ini, None, None, Some(&svc));

    assert_eq!(p.base_canvas, (1280, 720));
    assert_eq!(p.settings["video"]["fpsNum"], json!(30000));
    assert_eq!(p.settings["video"]["fpsDen"], json!(1001));
    let se: EncoderSettings = serde_json::from_value(p.settings["streamEncoder"].clone()).unwrap();
    assert_eq!(se.kind, EncoderKind::X264);
    assert_eq!(se.bitrate_kbps, 4500);
    assert_eq!(se.preset, EncoderPreset::Performance);
    assert_eq!(
        p.settings["recording"]["format"],
        serde_json::to_value(RecordingFormat::Mp4).unwrap()
    );
    assert_eq!(p.settings["recording"]["useStreamEncoder"], json!(false));
    assert!(p.warnings.iter().any(|w| w.contains("Lossless")));
    let d = p.destination.expect("destino");
    assert!(!d.has_key && !d.enabled);
    assert!(p.stream_key.is_none());
}

#[test]
fn servidor_automático_não_cria_destino() {
    let svc = json!({ "type": "rtmp_common", "settings": { "service": "Twitch", "server": "auto", "key": "x" } });
    let p = import_profile(
        "[Video]\nBaseCX=1920\nBaseCY=1080\n",
        None,
        None,
        Some(&svc),
    );
    assert!(p.destination.is_none());
    assert!(p.warnings.iter().any(|w| w.contains("automático")));
}

#[test]
fn fps_comum_29_97_vira_fração_ntsc() {
    let ini = "[Video]\nBaseCX=1920\nBaseCY=1080\nFPSType=0\nFPSCommon=29.97\n";
    let p = import_profile(ini, None, None, None);
    assert_eq!(p.settings["video"]["fpsNum"], json!(30000));
    assert_eq!(p.settings["video"]["fpsDen"], json!(1001));
}

// ------------------------------------------------------------------ Plano (RPC)

#[test]
fn pedido_exige_pasta_e_algo_para_importar() {
    assert!(ImportRequest::from_json(&json!({ "collection": "A" })).is_err());
    assert!(ImportRequest::from_json(&json!({ "root": "/x" })).is_err());
    let ok = ImportRequest::from_json(&json!({ "root": "/x", "profile": "P" })).unwrap();
    assert!(ok.import_scenes && ok.import_audio && ok.import_profile);
    assert!(!ok.import_stream_key, "chave começa desmarcada");
}

#[test]
fn plano_completo_a_partir_de_pasta() {
    let root = temp_root("plan");
    let req = ImportRequest {
        root: root.to_string_lossy().into_owned(),
        collection: Some("Stream Principal".into()),
        profile: Some("Stream Principal".into()),
        import_scenes: true,
        import_audio: true,
        import_profile: true,
        import_stream_key: false,
    };
    let plan = build_plan(&req, (1280, 720)).unwrap();
    assert_eq!(plan.patch["scenes"]["scenes"].as_array().unwrap().len(), 2);
    assert_eq!(
        plan.patch["audioMixer"]["channels"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(plan.patch["video"]["baseWidth"], json!(1920));
    assert_eq!(plan.summary["scenes"], json!(2));
    assert_eq!(plan.summary["streamKey"], json!(false));
    assert!(plan.stream_key.is_none(), "chave só com opt-in");
    assert!(plan.destination.is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn plano_com_chave_só_com_opt_in_e_sem_perfil_mantém_canvas() {
    let root = temp_root("key");
    let req = ImportRequest {
        root: root.to_string_lossy().into_owned(),
        collection: Some("Stream Principal".into()),
        profile: Some("Stream Principal".into()),
        import_scenes: false,
        import_audio: false,
        import_profile: false,
        import_stream_key: true,
    };
    let plan = build_plan(&req, (1280, 720)).unwrap();
    assert!(plan.patch.get("scenes").is_none());
    assert!(plan.patch.get("audioMixer").is_none());
    assert!(
        plan.patch.get("video").is_none(),
        "perfil desmarcado não altera vídeo"
    );
    // Sem a importação do perfil, o destino não entra; a chave também não.
    assert!(plan.stream_key.is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn plano_recusa_nome_de_arquivo_fora_da_pasta() {
    let root = temp_root("escape");
    let req = ImportRequest {
        root: root.to_string_lossy().into_owned(),
        collection: Some("../../etc/passwd".into()),
        profile: None,
        import_scenes: true,
        import_audio: true,
        import_profile: true,
        import_stream_key: false,
    };
    assert!(build_plan(&req, (1920, 1080)).is_err());
    let _ = fs::remove_dir_all(&root);
}
