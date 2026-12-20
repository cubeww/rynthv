use super::Editor;
use crate::model::*;
use std::collections::HashMap;

/// 把另一个工程里的音轨整体并进当前工程。
///
/// 只取音轨本身（音符、分组引用、混音、伴奏片段），不碰当前工程的曲速、
/// 拍号和词典，所以导入进来的音符落在原来的拍位、按当前曲速播放。
/// 组是按 uuid 查的，导入前必须重新发一遍 uuid，否则会和已有音轨串味。
pub fn append_project_tracks(editor: &mut Editor, mut project: Project) -> (usize, usize) {
    editor.finish();
    editor.begin("导入音轨");
    let mut renamed: HashMap<String, String> = HashMap::new();

    for group in project.library.iter_mut() {
        let fresh = uuid::Uuid::new_v4().to_string();
        renamed.insert(std::mem::replace(&mut group.uuid, fresh), group.uuid.clone());
        for note in group.notes.iter_mut() {
            note.renew_identity();
        }
    }

    let mut tracks = 0;
    let mut notes = 0;
    let mut appended = Vec::new();
    for mut track in project.tracks.drain(..) {
        let fresh = uuid::Uuid::new_v4().to_string();
        let old_main = std::mem::replace(&mut track.main_group.uuid, fresh.clone());
        renamed.insert(old_main, fresh);
        for note in track.main_group.notes.iter_mut() {
            note.renew_identity();
        }
        track.main_ref.renew_identity();
        track.main_ref.group_id = track.main_group.uuid.clone();
        for reference in track.groups.iter_mut() {
            reference.renew_identity();
            if let Some(fresh) = renamed.get(&reference.group_id) {
                reference.group_id = fresh.clone();
            }
        }
        // 同一份伴奏被导入两次会互相争用解码缓存，换一个轨道副本更稳。
        track.id = new_id();
        track.name = unique_name(editor, &track.name);
        track.disp_color = editor.project.next_track_color();
        track.disp_order = editor.project.tracks.len() as i32;
        notes += track.main_group.notes.len();
        for reference in &track.groups {
            if let Some(group) = project.library.iter().find(|g| g.uuid == reference.group_id) {
                notes += group.notes.len();
            }
        }
        appended.push(track);
        tracks += 1;
    }
    editor.project.library.extend(project.library);
    if let Some(first) = appended.first() {
        editor.track = first.id;
        editor.reference = Some(first.main_ref.id);
    }
    editor.project.tracks.extend(appended);
    editor.selected.clear();
    editor.finish();
    (tracks, notes)
}

/// 同名音轨自动加序号，避免一眼分不出哪条是导进来的。
fn unique_name(editor: &Editor, name: &str) -> String {
    if !editor.project.tracks.iter().any(|t| t.name == name) {
        return name.to_string();
    }
    for index in 2.. {
        let candidate = format!("{name} ({index})");
        if !editor.project.tracks.iter().any(|t| t.name == candidate) {
            return candidate;
        }
    }
    name.to_string()
}
