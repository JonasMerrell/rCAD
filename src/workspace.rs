//! A workspace holds every tab of a document: Part Studios, Assemblies,
//! Drawings, Manufacture, Simulation and PCB tabs.

use serde::{Deserialize, Serialize};

use crate::assembly::Assembly;
use crate::doc::Document;
use crate::drawing::Drawing;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Studio {
    pub name: String,
    pub doc: Document,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Tab {
    Studio(usize),
    Assembly(usize),
    Drawing(usize),
    /// Manufacture (CAM) tab.
    Cam(usize),
    /// Simulation (FEA) tab.
    Sim(usize),
    /// PCB tab: schematic and board.
    Pcb(usize),
}

impl Default for Tab {
    fn default() -> Self {
        Tab::Studio(0)
    }
}

impl Tab {
    /// Which kind of tab this is, in the order the grouped tab bar shows the kinds.
    pub fn kind(self) -> usize {
        match self {
            Tab::Studio(_) => 0,
            Tab::Assembly(_) => 1,
            Tab::Drawing(_) => 2,
            Tab::Cam(_) => 3,
            Tab::Sim(_) => 4,
            Tab::Pcb(_) => 5,
        }
    }

    /// The group header of a kind in the grouped tab bar (plural).
    pub fn kind_label(kind: usize) -> &'static str {
        ["Part Studios", "Assemblies", "Drawings", "Manufacture", "Simulations", "PCBs"].get(kind).copied().unwrap_or("Tabs")
    }
}

// A build without one of the optional areas keeps that area's tabs as they were read (not shown), so
// saving the document doesn't lose them.
#[cfg(feature = "cam")]
pub type Cam = crate::cam::Cam;
#[cfg(not(feature = "cam"))]
pub type Cam = serde_json::Value;
#[cfg(feature = "fea")]
pub type SimStudy = crate::fea::Study;
#[cfg(not(feature = "fea"))]
pub type SimStudy = serde_json::Value;
#[cfg(feature = "pcb")]
pub type Pcb = crate::pcb::Pcb;
#[cfg(not(feature = "pcb"))]
pub type Pcb = serde_json::Value;

impl Tab {
    /// Whether this build has the tab's kind (Manufacture, Simulation and PCB tabs are optional features).
    pub fn built(self) -> bool {
        match self {
            Tab::Cam(_) => cfg!(feature = "cam"),
            Tab::Sim(_) => cfg!(feature = "fea"),
            Tab::Pcb(_) => cfg!(feature = "pcb"),
            _ => true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workspace {
    pub format: String,
    pub studios: Vec<Studio>,
    #[serde(default)]
    pub assemblies: Vec<Assembly>,
    #[serde(default)]
    pub drawings: Vec<Drawing>,
    /// Manufacture tabs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cams: Vec<Cam>,
    /// Simulation tabs.
    #[serde(default, rename = "simulations", skip_serializing_if = "Vec::is_empty")]
    pub sims: Vec<SimStudy>,
    /// PCB tabs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pcbs: Vec<Pcb>,
    #[serde(default)]
    pub active: Tab,
    /// Saved snapshots (named versions to go back to), each a workspace JSON without versions.
    #[serde(default)]
    pub versions: Vec<Version>,
    /// The order of the tab bar, as the user arranged it; tabs not listed follow, by type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tab_order: Vec<Tab>,
    /// Copies of the machine models the Manufacture tabs use (`machine_file::Snapshot`), so the document
    /// computes on a computer without those machines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<MachineSnapshot>,
}

#[cfg(feature = "cam")]
pub type MachineSnapshot = crate::machine_file::Snapshot;
#[cfg(not(feature = "cam"))]
pub type MachineSnapshot = serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Version {
    pub name: String,
    pub created: String,
    pub data: String,
}

/// Current UTC time as "YYYY-MM-DD HH:MM".
pub fn now_string() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // civil from days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

impl Default for Workspace {
    fn default() -> Self {
        Workspace {
            format: "cad-rust-app/workspace-1".into(),
            studios: vec![Studio { name: "Part Studio 1".into(), doc: Document::default() }],
            assemblies: vec![],
            drawings: vec![],
            cams: vec![],
            sims: vec![],
            pcbs: vec![],
            active: Tab::Studio(0),
            versions: vec![],
            tab_order: vec![],
            machines: vec![],
        }
    }
}

impl Workspace {
    /// Snapshot everything except the version list.
    pub fn make_version(&mut self, name: String) {
        let mut copy = self.clone();
        copy.versions.clear();
        // the machines are kept once, in the document itself
        copy.machines.clear();
        self.versions.push(Version { name, created: now_string(), data: copy.to_json() });
    }

    /// Replace the content with a version, keeping the version list.
    pub fn restore(&mut self, i: usize) -> Result<(), String> {
        let v = self.versions.get(i).ok_or("no such version")?;
        let mut w: Workspace = serde_json::from_str(&v.data).map_err(|e| e.to_string())?;
        w.restore_f32_fixes();
        w.versions = std::mem::take(&mut self.versions);
        *self = w;
        Ok(())
    }

    /// Every tab in tab-bar order.
    pub fn tabs(&self) -> Vec<Tab> {
        let all = (0..self.studios.len())
            .map(Tab::Studio)
            .chain((0..self.assemblies.len()).map(Tab::Assembly))
            .chain((0..self.drawings.len()).map(Tab::Drawing))
            .chain((0..self.cams.len()).map(Tab::Cam))
            .chain((0..self.sims.len()).map(Tab::Sim))
            .chain((0..self.pcbs.len()).map(Tab::Pcb));
        let all: Vec<Tab> = all.filter(|t| t.built()).collect();
        let mut out: Vec<Tab> = self.tab_order.iter().copied().filter(|t| all.contains(t)).collect();
        out.dedup();
        out.extend(all.into_iter().filter(|t| !self.tab_order.contains(t)));
        out
    }

    /// Move a tab `by` places along the tab bar (negative is left).
    pub fn move_tab(&mut self, t: Tab, by: isize) {
        let mut v = self.tabs();
        let Some(i) = v.iter().position(|x| *x == t) else { return };
        let j = (i as isize + by).clamp(0, v.len() as isize - 1) as usize;
        let x = v.remove(i);
        v.insert(j, x);
        self.tab_order = v;
    }

    /// The tabs with each kind together (Part Studios, Assemblies, Drawings, Manufacture,
    /// Simulation, PCB), each kind in the order the user arranged it.
    pub fn tabs_grouped(&self) -> Vec<Tab> {
        let mut v = self.tabs();
        v.sort_by_key(|t| t.kind());
        v
    }

    /// Move a tab `by` places among the tabs of its own kind (for the grouped tab bar): the
    /// other kinds keep their places in the manual order.
    pub fn move_tab_in_kind(&mut self, t: Tab, by: isize) {
        let mut v = self.tabs();
        let slots: Vec<usize> = (0..v.len()).filter(|&i| v[i].kind() == t.kind()).collect();
        let mut kind: Vec<Tab> = slots.iter().map(|&i| v[i]).collect();
        let Some(i) = kind.iter().position(|x| *x == t) else { return };
        let j = (i as isize + by).clamp(0, kind.len() as isize - 1) as usize;
        let x = kind.remove(i);
        kind.insert(j, x);
        for (s, k) in slots.into_iter().zip(kind) {
            v[s] = k;
        }
        self.tab_order = v;
    }

    /// Keep the tab order right after tab `t` is removed (later tabs of its kind move down one).
    pub fn forget_tab(&mut self, t: Tab) {
        let same = |a: Tab, b: Tab| std::mem::discriminant(&a) == std::mem::discriminant(&b);
        let idx = |t: Tab| match t {
            Tab::Studio(i) | Tab::Assembly(i) | Tab::Drawing(i) | Tab::Cam(i) | Tab::Sim(i) | Tab::Pcb(i) => i,
        };
        let with = |t: Tab, i: usize| match t {
            Tab::Studio(_) => Tab::Studio(i),
            Tab::Assembly(_) => Tab::Assembly(i),
            Tab::Drawing(_) => Tab::Drawing(i),
            Tab::Cam(_) => Tab::Cam(i),
            Tab::Sim(_) => Tab::Sim(i),
            Tab::Pcb(_) => Tab::Pcb(i),
        };
        self.tab_order.retain(|x| *x != t);
        for x in &mut self.tab_order {
            if same(*x, t) && idx(*x) > idx(t) {
                *x = with(*x, idx(*x) - 1);
            }
        }
    }

    /// Whether tab `t` exists.
    pub fn has_tab(&self, t: Tab) -> bool {
        if !t.built() {
            return false;
        }
        match t {
            Tab::Studio(i) => i < self.studios.len(),
            Tab::Assembly(i) => i < self.assemblies.len(),
            Tab::Drawing(i) => i < self.drawings.len(),
            Tab::Cam(i) => i < self.cams.len(),
            Tab::Sim(i) => i < self.sims.len(),
            Tab::Pcb(i) => i < self.pcbs.len(),
        }
    }

    /// After Part Studio `i` was removed from `studios`: drop what used it and renumber what used
    /// later ones (assembly instances, drawing views, manufacture and simulation tabs).
    pub fn fix_refs_after_studio_removed(&mut self, i: usize) {
        let fix = |k: usize| if k > i { k - 1 } else { k };
        let carried = crate::assembly::carry(&self.assemblies);
        for a in &mut self.assemblies {
            a.instances.retain(|x| x.sub.is_some() || x.studio != i);
            for x in a.instances.iter_mut().filter(|x| x.sub.is_none()) {
                x.studio = fix(x.studio);
            }
        }
        crate::assembly::put_back(&mut self.assemblies, &carried, &Some);
        for d in &mut self.drawings {
            // assembly views name an assembly; their studio number means nothing
            d.views.retain(|v| v.assembly.is_some() || v.studio != i);
            for v in d.views.iter_mut().filter(|v| v.assembly.is_none()) {
                v.studio = fix(v.studio);
            }
            d.prune_views();
        }
        #[cfg(feature = "cam")]
        for c in &mut self.cams {
            if c.studio == i {
                c.studio = 0;
                c.bodies.clear();
            } else {
                c.studio = fix(c.studio);
            }
        }
        #[cfg(feature = "fea")]
        for c in &mut self.sims {
            if c.studio == i {
                c.studio = 0;
                c.bodies.clear();
                c.supports.iter_mut().for_each(|x| x.faces.clear());
                c.loads.iter_mut().for_each(|x| x.faces.clear());
            } else {
                c.studio = fix(c.studio);
            }
        }
        // the same on the tabs of an area this build leaves out, as they were read
        #[cfg(not(all(feature = "cam", feature = "fea")))]
        {
            #[cfg(not(feature = "cam"))]
            let cams = self.cams.iter_mut();
            #[cfg(feature = "cam")]
            let cams = std::iter::empty();
            #[cfg(not(feature = "fea"))]
            let sims = self.sims.iter_mut();
            #[cfg(feature = "fea")]
            let sims = std::iter::empty();
            for c in cams.chain(sims) {
                let Some(s) = c.get("studio").and_then(|s| s.as_u64()) else { continue };
                if s as usize == i {
                    c["studio"] = 0.into();
                    c["bodies"] = serde_json::json!([]);
                    for list in ["supports", "loads"] {
                        if let Some(v) = c.get_mut(list).and_then(|v| v.as_array_mut()) {
                            v.iter_mut().filter(|x| x.get("faces").is_some()).for_each(|x| x["faces"] = serde_json::json!([]));
                        }
                    }
                } else {
                    c["studio"] = fix(s as usize).into();
                }
            }
        }
    }

    /// Remove assembly `i` and what refers to it: instances of it in other assemblies, drawing
    /// views of it and circuit links to its mates; later assemblies are renumbered.
    pub fn remove_assembly(&mut self, i: usize) {
        if i >= self.assemblies.len() {
            return;
        }
        let carried = crate::assembly::carry(&self.assemblies);
        self.assemblies.remove(i);
        let fix = |k: usize| if k > i { k - 1 } else { k };
        for a in &mut self.assemblies {
            a.instances.retain(|x| x.sub != Some(i));
            for x in &mut a.instances {
                x.sub = x.sub.map(fix);
            }
        }
        crate::assembly::put_back(&mut self.assemblies, &carried, &|k| (k != i).then(|| fix(k)));
        for d in &mut self.drawings {
            d.views.retain(|v| v.assembly != Some(i));
            for v in &mut d.views {
                v.assembly = v.assembly.map(fix);
            }
            d.bom = d.bom.filter(|b| b.0 != i).map(|(k, at)| (fix(k), at));
            d.prune_views();
        }
        #[cfg(feature = "pcb")]
        for p in &mut self.pcbs {
            p.sim.links.retain(|l| l.assembly != i);
            for l in &mut p.sim.links {
                l.assembly = fix(l.assembly);
            }
        }
        // (the same on PCB tabs as they were read, in a build without them)
        #[cfg(not(feature = "pcb"))]
        for p in &mut self.pcbs {
            if let Some(links) = p.get_mut("sim").and_then(|s| s.get_mut("links")).and_then(|l| l.as_array_mut()) {
                links.retain(|l| l.get("assembly").and_then(|a| a.as_u64()) != Some(i as u64));
                for l in links.iter_mut() {
                    if let Some(a) = l.get("assembly").and_then(|a| a.as_u64()) {
                        l["assembly"] = fix(a as usize).into();
                    }
                }
            }
        }
    }

    /// Mend sketch positions older versions stored through f32, in every Part Studio.
    fn restore_f32_fixes(&mut self) {
        for st in &mut self.studios {
            st.doc.restore_f32_fixes();
        }
    }

    /// Load a workspace, or a single Part Studio document saved by older versions.
    pub fn from_json(s: &str) -> Result<Workspace, String> {
        match serde_json::from_str::<Workspace>(s) {
            Ok(mut w) if w.format.starts_with("cad-rust-app/workspace") => {
                #[cfg(feature = "cam")]
                crate::machine_file::register(&w.machines);
                w.restore_f32_fixes();
                return Ok(w);
            }
            // a workspace that doesn't read isn't an old single document: say what is wrong with it
            Err(e) if crate::vcs::is_document(s) => {
                let e = e.to_string();
                return Err(match e.split_once(", expected") {
                    Some((what, _)) if what.starts_with("unknown variant") => format!("{what}: it was probably saved by a newer rCAD, update this one to open it"),
                    _ => e,
                });
            }
            _ => {}
        }
        let doc = Document::from_json(s)?;
        Ok(Workspace { studios: vec![Studio { name: "Part Studio 1".into(), doc }], ..Default::default() })
    }

    /// Bring the copies of the machines the Manufacture tabs use up to date (before saving).
    #[cfg(feature = "cam")]
    pub fn refresh_machines(&mut self) -> bool {
        let refs: Vec<String> = self.cams.iter().map(|c| c.machine.model.clone()).collect();
        crate::machine_file::refresh(&mut self.machines, &refs)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document that doesn't read says why, not what an old single-part file would lack.
    #[test]
    fn a_newer_document_says_so() {
        let mut v = serde_json::to_value(Workspace::default()).unwrap();
        v["studios"][0]["doc"]["features"] = serde_json::json!([{"id": 1, "name": "X", "suppressed": false, "op": {"type": "FutureThing"}}]);
        let e = Workspace::from_json(&v.to_string()).unwrap_err();
        assert!(e.contains("FutureThing") && e.contains("newer rCAD") && e.len() < 200, "{e}");
        let whole = Workspace::default().to_json();
        let e = Workspace::from_json(&whole[..whole.len() / 2]).unwrap_err();
        assert!(e.contains("EOF"), "{e}");
    }

    #[test]
    fn versions_and_old_files() {
        let mut w = Workspace::default();
        w.studios[0].doc.variables.push(crate::doc::Variable { name: "w".into(), expr: "10".into() });
        w.make_version("V1".into());
        w.studios[0].doc.variables[0].expr = "20".into();
        w.restore(0).unwrap();
        assert_eq!(w.studios[0].doc.variables[0].expr, "10");
        assert_eq!(w.versions.len(), 1);
        // a single-document file loads as one Part Studio
        let old = crate::doc::Document::default().to_json();
        let w2 = Workspace::from_json(&old).unwrap();
        assert_eq!(w2.studios.len(), 1);
        assert!(now_string().len() >= 16);
    }

    #[test]
    fn tab_order() {
        let mut w = Workspace::default();
        w.studios.push(Studio { name: "B".into(), doc: Document::default() });
        w.assemblies.push(Default::default());
        assert_eq!(w.tabs(), vec![Tab::Studio(0), Tab::Studio(1), Tab::Assembly(0)]);
        w.move_tab(Tab::Assembly(0), -2);
        assert_eq!(w.tabs(), vec![Tab::Assembly(0), Tab::Studio(0), Tab::Studio(1)]);
        // a new tab goes at the end
        w.drawings.push(Default::default());
        assert_eq!(w.tabs().last(), Some(&Tab::Drawing(0)));
        // removing a studio renumbers the later one
        w.studios.remove(0);
        w.forget_tab(Tab::Studio(0));
        assert_eq!(w.tabs(), vec![Tab::Assembly(0), Tab::Studio(0), Tab::Drawing(0)]);
        let back = Workspace::from_json(&w.to_json()).unwrap();
        assert_eq!(back.tabs(), w.tabs());
    }

    /// Deleting a tab renumbers what names the later ones: a drawing's parts list, and the mates onto parts
    /// inside a sub-assembly.
    #[test]
    fn deleting_tabs_keeps_references() {
        use crate::assembly::{Assembly, ConnRef, Connector, Instance, Mate, MateKind, Pose};
        let part = |id: u64, studio: usize| Instance { id, name: format!("p{id}"), studio, body: (1, 0), pose: Pose { t: [10.0 * id as f64, 0.0, 0.0], ..Default::default() }, fixed: false, hidden: false, sub: None };
        let mut w = Workspace::default();
        w.studios.push(Studio { name: "B".into(), doc: Document::default() });
        w.assemblies.push(Assembly { name: "first".into(), ..Default::default() });
        w.assemblies.push(Assembly { name: "sub".into(), instances: vec![part(1, 0), part(2, 1)], ..Default::default() });
        // the assembly above holds the sub-assembly by its second part
        let held = Connector { inst: 1, origin: [20.0, 0.0, 5.0], z: [0.0, 0.0, 1.0], x: [1.0, 0.0, 0.0], on: Some(ConnRef { leaf: 1, kind: 0, index: 0, centre: false, size: 0.0, name: 0 }) };
        let other = Connector { inst: 2, on: None, ..held };
        let mate = Mate { id: 3, name: "m".into(), kind: MateKind::Fastened, a: Some(held), b: Some(other), flip: false, offset: 0.0, offset_xy: [0.0; 2], rotation: 0.0, limits: None, suppressed: false };
        let top = Assembly { name: "top".into(), instances: vec![Instance { sub: Some(1), pose: Pose::default(), ..part(1, 0) }, part(2, 1)], mates: vec![mate], ..Default::default() };
        w.assemblies.push(top);
        let mut d = Drawing { bom: Some((2, [0.0; 2])), ..Default::default() };
        d.views.push(crate::drawing::DrawView { id: 1, assembly: Some(0), ..Default::default() });
        d.views.push(crate::drawing::DrawView { id: 2, assembly: Some(0), detail: Some((1, [0.0; 2], 5.0)), ..Default::default() });
        d.views.push(crate::drawing::DrawView { id: 3, assembly: Some(2), ..Default::default() });
        d.dims.push(crate::drawing::DrawDim { id: 4, view: 1, ..Default::default() });
        d.dims.push(crate::drawing::DrawDim { id: 5, view: 3, ..Default::default() });
        w.drawings.push(d);

        w.remove_assembly(0);
        assert_eq!(w.drawings[0].bom.map(|b| b.0), Some(1), "the parts list is still the top assembly's");
        assert_eq!(w.drawings[0].views.iter().map(|v| (v.id, v.assembly)).collect::<Vec<_>>(), vec![(3, Some(1))]);
        assert_eq!(w.drawings[0].dims.iter().map(|x| x.id).collect::<Vec<_>>(), vec![5]);
        // the first Part Studio goes, and the sub-assembly's first part with it
        w.studios.remove(0);
        w.fix_refs_after_studio_removed(0);
        assert_eq!(w.assemblies[0].instances.len(), 1);
        let c = w.assemblies[1].mates[0].a.unwrap();
        assert_eq!((c.on.unwrap().leaf, c.origin), (0, [20.0, 0.0, 5.0]));
        w.remove_assembly(1);
        assert!(w.drawings[0].bom.is_none());
    }

    #[test]
    fn grouped_tabs() {
        let mut w = Workspace::default();
        w.studios.push(Studio { name: "B".into(), doc: Document::default() });
        w.assemblies.push(Default::default());
        w.drawings.push(Default::default());
        // own order: A1, S0, D0, S1
        w.tab_order = vec![Tab::Assembly(0), Tab::Studio(0), Tab::Drawing(0), Tab::Studio(1)];
        assert_eq!(w.tabs_grouped(), vec![Tab::Studio(0), Tab::Studio(1), Tab::Assembly(0), Tab::Drawing(0)]);
        // moving inside a group swaps the studios' slots only; the own order is otherwise kept
        w.move_tab_in_kind(Tab::Studio(1), -1);
        assert_eq!(w.tabs(), vec![Tab::Assembly(0), Tab::Studio(1), Tab::Drawing(0), Tab::Studio(0)]);
        assert_eq!(w.tabs_grouped(), vec![Tab::Studio(1), Tab::Studio(0), Tab::Assembly(0), Tab::Drawing(0)]);
        // past the end of the group stays put
        w.move_tab_in_kind(Tab::Assembly(0), 3);
        assert_eq!(w.tabs()[0], Tab::Assembly(0));
    }

    #[test]
    fn deleting_tabs_renumbers_drawing_views() {
        use crate::drawing::{DrawView, Drawing};
        let mut w = Workspace::default();
        w.studios.push(Studio { name: "B".into(), doc: Document::default() });
        w.assemblies = vec![Default::default(), Default::default(), Default::default()];
        let view = |studio: usize, assembly: Option<usize>| DrawView { studio, assembly, ..Default::default() };
        w.drawings.push(Drawing { views: vec![view(0, Some(0)), view(0, Some(2)), view(1, None), view(0, None)], ..Default::default() });
        // deleting Part Studio 1 keeps the assembly views (they carry studio 0)
        w.studios.remove(0);
        w.fix_refs_after_studio_removed(0);
        let v = &w.drawings[0].views;
        assert_eq!(v.len(), 3);
        assert_eq!((v[2].studio, v[2].assembly), (0, None));
        // deleting assembly 1 drops its view and the view of assembly 3 follows it
        w.remove_assembly(0);
        let v: Vec<Option<usize>> = w.drawings[0].views.iter().map(|v| v.assembly).collect();
        assert_eq!(v, vec![Some(1), None]);
        assert!(w.has_tab(Tab::Assembly(1)) && !w.has_tab(Tab::Assembly(2)) && !w.has_tab(Tab::Pcb(0)));
    }

    #[test]
    fn configuration_overrides_variables() {
        let mut d = crate::doc::Document::default();
        d.variables.push(crate::doc::Variable { name: "w".into(), expr: "10".into() });
        let mut c = crate::doc::Config { name: "Big".into(), values: Default::default() };
        c.values.insert("w".into(), "30".into());
        d.configs.push(c);
        assert_eq!(d.var_values().0["w"], 10.0);
        d.active_config = Some(0);
        assert_eq!(d.var_values().0["w"], 30.0);
    }

    #[test]
    #[cfg(not(any(feature = "cam", feature = "fea", feature = "pcb")))]
    fn tabs_of_left_out_areas_are_kept() {
        let mut w = Workspace::default();
        w.studios.push(Studio { name: "Part Studio 2".into(), doc: Document::default() });
        w.cams.push(serde_json::json!({"name": "Manufacture 1", "studio": 1, "bodies": [[3, 0]]}));
        w.sims.push(serde_json::json!({"name": "Simulation 1", "studio": 0, "bodies": [[3, 0]], "loads": [{"faces": [1]}]}));
        w.pcbs.push(serde_json::json!({"name": "PCB 1", "sim": {"links": [{"assembly": 0}, {"assembly": 2}]}}));
        w.active = Tab::Cam(0);
        let mut w = Workspace::from_json(&w.to_json()).unwrap();
        // not shown, but saved again as they were
        assert_eq!(w.tabs(), vec![Tab::Studio(0), Tab::Studio(1)]);
        assert!(!w.has_tab(w.active));
        assert_eq!(w.cams[0]["bodies"], serde_json::json!([[3, 0]]));
        // and renumbered with the tabs they name
        w.fix_refs_after_studio_removed(0);
        assert_eq!((w.cams[0]["studio"].clone(), w.cams[0]["bodies"].clone()), (serde_json::json!(0), serde_json::json!([[3, 0]])));
        assert_eq!((w.sims[0]["bodies"].clone(), w.sims[0]["loads"][0]["faces"].clone()), (serde_json::json!([]), serde_json::json!([])));
        w.assemblies.push(Default::default());
        w.remove_assembly(0);
        assert_eq!(w.pcbs[0]["sim"]["links"], serde_json::json!([{"assembly": 1}]));
    }
}
