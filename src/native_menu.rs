//! Native application-menu integration.
//!
//! The platform bridge owns only native menu presentation and a bounded queue
//! of user intents. Application state is deliberately kept on the egui side.

use eframe::egui;
use std::sync::Arc;

const MAX_MENU_DEPTH: usize = 8;
const MAX_MENU_NODES: usize = 512;

#[repr(isize)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    New = 1,
    Open,
    Save,
    SaveAs,
    ImportSvg,
    ImportImage,
    ExportSvg,
    ReviewGcode,
    Undo,
    Redo,
    SelectAll,
    Duplicate,
    Delete,
    Cut,
    Copy,
    Paste,
    FitPage,
    ZoomIn,
    ZoomOut,
    ToggleGrid,
    ToggleSnap,
    Settings,
    Help,
    About,
    DrawRectangle,
    DrawCircle,
    DrawEllipse,
    DrawTriangle,
    DrawPentagon,
    DrawHexagon,
    DrawLine,
    DrawPolyline,
    DrawArcThree,
    DrawArcCenter,
    DrawBezier,
    DrawBSpline,
    DrawPeriodicBSpline,
    EditNodes,
    PreciseMove,
    EditGeometry,
    CreateText,
    EditText,
    VariableText,
    TextOnPath,
    DetachText,
    EditImage,
    TraceImage,
    Symbols,
    JoinPaths,
    SplitPath,
    StretchPath,
    TrimContours,
    TrimExtend,
    ManualBridges,
    Clone,
    LinearArray,
    RadialArray,
    PathArray,
    LinkedOffset,
    EditLink,
    SelectSource,
    SelectGuide,
    MakeIndependent,
    Effects,
    BooleanUnion,
    BooleanDifference,
    BooleanIntersection,
    BooleanXor,
    Offset,
    Corners,
    ConvertPath,
    RotateClockwise,
    RotateCounterclockwise,
    MirrorHorizontal,
    MirrorVertical,
    Group,
    Ungroup,
    AlignLeft,
    AlignHCenter,
    AlignRight,
    AlignTop,
    AlignVCenter,
    AlignBottom,
    AlignCenters,
    DistributeH,
    DistributeV,
    EqualWidth,
    EqualHeight,
    NudgeLeft,
    NudgeRight,
    NudgeUp,
    NudgeDown,
    Calibration,
    CodeGenerator,
    Measurement,
    Preview,
    Devices,
    Optimization,
    SelectPage,
    SelectUnplaced,
    NewJob,
    ImportJobs,
    AddPage,
    JobPageDefaults,
    CopyJob,
    ExportJob,
    DeleteJob,
    JobUp,
    JobDown,
    CopyPage,
    DeletePage,
    PageLeft,
    PageRight,
    PageSettings,
    ArrangeWorkspace,
    MoveSelectionPage,
    DetachSelectionPage,
    PageSize400,
    PageSize300,
    PageSizeA4Landscape,
    PageSizeA4Portrait,
    FitUnplaced,
    SelectTool,
    PanTool,
    ContinuousScissors,
    RotationHandles,
    ResetRotationCentre,
    SelectLayerArtwork,
    AssignActiveLayer,
    UnassignProcessing,
    CopyLayerSettings,
    PasteLayerSettings,
    // Append new actions to preserve the numeric tags of existing native actions.
    ConvertSmoothCurve,
    CodeGeneratorBarcode,
    CloseWindow,
    BoxDesigner,
    Nesting,
    ReferenceSheets,
    Feedback,
    DrawStar,
    DrawDualStar,
    MakeNoGo,
    RestoreNoGoArtwork,
    CreateUsableCutout,
    ExportPdf,
    ToggleFileFills,
    Blend,
    PatternAlongPath,
    OpenRecent,
    ClearRecentProjects,
    SeparateContours,
    ToggleEngravingAreas,
    AdvancedDuplicate,
    SoftwareUpdates,
    DividePage,
}

#[cfg(any(target_os = "macos", test))]
impl Action {
    pub const ALL: &'static [Self] = &[
        Self::New,
        Self::Open,
        Self::Save,
        Self::SaveAs,
        Self::ImportSvg,
        Self::ImportImage,
        Self::ExportSvg,
        Self::ReviewGcode,
        Self::Undo,
        Self::Redo,
        Self::SelectAll,
        Self::Duplicate,
        Self::Delete,
        Self::Cut,
        Self::Copy,
        Self::Paste,
        Self::FitPage,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ToggleGrid,
        Self::ToggleSnap,
        Self::Settings,
        Self::Help,
        Self::About,
        Self::DrawRectangle,
        Self::DrawCircle,
        Self::DrawEllipse,
        Self::DrawTriangle,
        Self::DrawPentagon,
        Self::DrawHexagon,
        Self::DrawLine,
        Self::DrawPolyline,
        Self::DrawArcThree,
        Self::DrawArcCenter,
        Self::DrawBezier,
        Self::DrawBSpline,
        Self::DrawPeriodicBSpline,
        Self::EditNodes,
        Self::PreciseMove,
        Self::EditGeometry,
        Self::CreateText,
        Self::EditText,
        Self::VariableText,
        Self::TextOnPath,
        Self::DetachText,
        Self::EditImage,
        Self::TraceImage,
        Self::Symbols,
        Self::JoinPaths,
        Self::SplitPath,
        Self::StretchPath,
        Self::TrimContours,
        Self::TrimExtend,
        Self::ManualBridges,
        Self::Clone,
        Self::LinearArray,
        Self::RadialArray,
        Self::PathArray,
        Self::LinkedOffset,
        Self::EditLink,
        Self::SelectSource,
        Self::SelectGuide,
        Self::MakeIndependent,
        Self::Effects,
        Self::BooleanUnion,
        Self::BooleanDifference,
        Self::BooleanIntersection,
        Self::BooleanXor,
        Self::Offset,
        Self::Corners,
        Self::ConvertPath,
        Self::RotateClockwise,
        Self::RotateCounterclockwise,
        Self::MirrorHorizontal,
        Self::MirrorVertical,
        Self::Group,
        Self::Ungroup,
        Self::AlignLeft,
        Self::AlignHCenter,
        Self::AlignRight,
        Self::AlignTop,
        Self::AlignVCenter,
        Self::AlignBottom,
        Self::AlignCenters,
        Self::DistributeH,
        Self::DistributeV,
        Self::EqualWidth,
        Self::EqualHeight,
        Self::NudgeLeft,
        Self::NudgeRight,
        Self::NudgeUp,
        Self::NudgeDown,
        Self::Calibration,
        Self::CodeGenerator,
        Self::Measurement,
        Self::Preview,
        Self::Devices,
        Self::Optimization,
        Self::SelectPage,
        Self::SelectUnplaced,
        Self::NewJob,
        Self::ImportJobs,
        Self::AddPage,
        Self::JobPageDefaults,
        Self::CopyJob,
        Self::ExportJob,
        Self::DeleteJob,
        Self::JobUp,
        Self::JobDown,
        Self::CopyPage,
        Self::DeletePage,
        Self::PageLeft,
        Self::PageRight,
        Self::PageSettings,
        Self::ArrangeWorkspace,
        Self::MoveSelectionPage,
        Self::DetachSelectionPage,
        Self::PageSize400,
        Self::PageSize300,
        Self::PageSizeA4Landscape,
        Self::PageSizeA4Portrait,
        Self::FitUnplaced,
        Self::SelectTool,
        Self::PanTool,
        Self::ContinuousScissors,
        Self::RotationHandles,
        Self::ResetRotationCentre,
        Self::SelectLayerArtwork,
        Self::AssignActiveLayer,
        Self::UnassignProcessing,
        Self::CopyLayerSettings,
        Self::PasteLayerSettings,
        Self::ConvertSmoothCurve,
        Self::CodeGeneratorBarcode,
        Self::CloseWindow,
        Self::BoxDesigner,
        Self::Nesting,
        Self::ReferenceSheets,
        Self::Feedback,
        Self::DrawStar,
        Self::DrawDualStar,
        Self::MakeNoGo,
        Self::RestoreNoGoArtwork,
        Self::CreateUsableCutout,
        Self::ExportPdf,
        Self::ToggleFileFills,
        Self::Blend,
        Self::PatternAlongPath,
        Self::OpenRecent,
        Self::ClearRecentProjects,
        Self::SeparateContours,
        Self::ToggleEngravingAreas,
        Self::AdvancedDuplicate,
        Self::SoftwareUpdates,
        Self::DividePage,
    ];

    pub(crate) fn from_tag(tag: isize) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|action| *action as isize == tag)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub action: Option<Action>,
    pub target: Option<u64>,
    pub revision: Option<u64>,
    pub title: String,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub key: &'static str,
    pub shift: bool,
    pub separator_before: bool,
    pub submenu: Option<Section>,
    pub icon_png: Option<Arc<[u8]>>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Intent {
    pub action: Action,
    pub target: Option<u64>,
    pub revision: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub key: &'static str,
    pub title: String,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub sections: Vec<Section>,
    pub application_settings: Item,
}

impl Snapshot {
    pub fn actions(&self) -> Vec<&Item> {
        fn collect<'a>(items: &'a [Item], actions: &mut Vec<&'a Item>) {
            for item in items {
                if item.action.is_some() && item.submenu.is_none() {
                    actions.push(item);
                }
                if let Some(submenu) = item.submenu.as_ref() {
                    collect(&submenu.items, actions);
                }
            }
        }

        let mut actions = Vec::new();
        if self.application_settings.action.is_some() && self.application_settings.submenu.is_none()
        {
            actions.push(&self.application_settings);
        }
        for section in &self.sections {
            collect(&section.items, &mut actions);
        }
        actions
    }
}

fn validate_snapshot(snapshot: &Snapshot) -> Result<(), String> {
    fn validate_items(items: &[Item], depth: usize, nodes: &mut usize) -> Result<(), String> {
        if depth > MAX_MENU_DEPTH {
            return Err(format!("native menu depth exceeds {MAX_MENU_DEPTH}"));
        }
        for item in items {
            *nodes += 1;
            if *nodes > MAX_MENU_NODES {
                return Err(format!("native menu node count exceeds {MAX_MENU_NODES}"));
            }
            match (item.action, item.submenu.as_ref()) {
                (Some(_), None) => {}
                (None, Some(submenu)) => validate_items(&submenu.items, depth + 1, nodes)?,
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "native menu item '{}' cannot be both an action and a submenu",
                        item.title
                    ));
                }
                (None, None) => {
                    return Err(format!(
                        "native menu item '{}' must be an action or a submenu",
                        item.title
                    ));
                }
            }
        }
        Ok(())
    }

    if snapshot.application_settings.action.is_none()
        || snapshot.application_settings.submenu.is_some()
    {
        return Err("application Settings must be a leaf action".to_owned());
    }
    let mut nodes = 1 + snapshot.sections.len();
    if nodes > MAX_MENU_NODES {
        return Err(format!("native menu node count exceeds {MAX_MENU_NODES}"));
    }
    for section in &snapshot.sections {
        validate_items(&section.items, 1, &mut nodes)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{Action, Intent, Item, Section, Snapshot};
    use eframe::egui;
    use objc2::declare::ClassBuilder;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Sel};
    use objc2::{msg_send_id, sel, ClassType};
    use objc2_app_kit::{
        NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags,
        NSImage, NSMenu, NSMenuItem,
    };
    use objc2_foundation::{MainThreadMarker, NSData, NSObject, NSSize, NSString};
    use std::cell::RefCell;
    use std::collections::{hash_map::DefaultHasher, HashMap, VecDeque};
    use std::hash::{Hash, Hasher};
    use std::sync::{Arc, Mutex, OnceLock};

    const MAX_QUEUED_ACTIONS: usize = 32;
    const TARGET_CLASS_NAME: &str = "SparkLineNativeMenuTarget";

    static ACTIONS: OnceLock<Mutex<VecDeque<Intent>>> = OnceLock::new();
    static ITEM_INTENTS: OnceLock<Mutex<HashMap<usize, Intent>>> = OnceLock::new();
    static REPAINT_CONTEXT: OnceLock<Mutex<Option<egui::Context>>> = OnceLock::new();
    static TARGET_CLASS: OnceLock<&'static AnyClass> = OnceLock::new();

    thread_local! {
        static NATIVE_MENU: RefCell<Option<NativeMenu>> = const { RefCell::new(None) };
    }

    struct NativeItem {
        action: Option<Action>,
        item: Retained<NSMenuItem>,
        submenu: Option<NativeBranch>,
    }

    impl Drop for NativeItem {
        fn drop(&mut self) {
            let key = item_key(&self.item);
            match item_intents().lock() {
                Ok(mut intents) => {
                    intents.remove(&key);
                }
                Err(poisoned) => {
                    poisoned.into_inner().remove(&key);
                }
            }
        }
    }

    struct NativeBranch {
        key: &'static str,
        menu: Retained<NSMenu>,
        items: Vec<NativeItem>,
    }

    struct NativeSection {
        key: &'static str,
        root: Retained<NSMenuItem>,
        menu: Retained<NSMenu>,
        items: Vec<NativeItem>,
    }

    struct NativeMenu {
        main_menu: Retained<NSMenu>,
        application_menu: Retained<NSMenu>,
        previous_help_menu: Option<Retained<NSMenu>>,
        target: Retained<AnyObject>,
        settings_item: NativeItem,
        sections: Vec<NativeSection>,
        images: Vec<CachedImage>,
        snapshot: Snapshot,
    }

    struct CachedImage {
        hash: u64,
        bytes: Arc<[u8]>,
        image: Retained<NSImage>,
    }

    fn validated_intent(
        metadata: &HashMap<usize, Intent>,
        key: usize,
        tag: isize,
    ) -> Option<Intent> {
        let tag_action = Action::from_tag(tag)?;
        metadata
            .get(&key)
            .copied()
            .filter(|intent| intent.action == tag_action)
    }

    fn item_key(item: &NSMenuItem) -> usize {
        item as *const NSMenuItem as usize
    }

    fn refresh_item_intents(native: &NativeMenu) {
        fn collect(native: &[NativeItem], snapshot: &[Item], intents: &mut HashMap<usize, Intent>) {
            for (native, item) in native.iter().zip(snapshot) {
                if let Some(action) = item.action.filter(|_| item.submenu.is_none()) {
                    intents.insert(
                        item_key(&native.item),
                        Intent {
                            action,
                            target: item.target,
                            revision: item.revision,
                        },
                    );
                }
                if let (Some(native), Some(section)) =
                    (native.submenu.as_ref(), item.submenu.as_ref())
                {
                    collect(&native.items, &section.items, intents);
                }
            }
        }

        let mut updated = HashMap::with_capacity(super::MAX_MENU_NODES);
        if let Some(action) = native.snapshot.application_settings.action {
            updated.insert(
                item_key(&native.settings_item.item),
                Intent {
                    action,
                    target: native.snapshot.application_settings.target,
                    revision: native.snapshot.application_settings.revision,
                },
            );
        }
        for (native, section) in native.sections.iter().zip(&native.snapshot.sections) {
            collect(&native.items, &section.items, &mut updated);
        }
        match item_intents().lock() {
            Ok(mut intents) => *intents = updated,
            Err(poisoned) => *poisoned.into_inner() = updated,
        }
    }

    unsafe extern "C" fn handle_menu_action(
        _target: *mut AnyObject,
        _selector: Sel,
        sender: *mut NSMenuItem,
    ) {
        // SAFETY: AppKit invokes this selector with the non-null NSMenuItem
        // that owns it, for the duration of the callback.
        let Some(sender) = sender.as_ref() else {
            return;
        };
        let key = sender as *const NSMenuItem as usize;
        let intent = {
            let metadata = match item_intents().lock() {
                Ok(metadata) => metadata,
                Err(poisoned) => poisoned.into_inner(),
            };
            validated_intent(&metadata, key, sender.tag())
        };
        let Some(intent) = intent else {
            return;
        };

        let mut queue = match actions().lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        enqueue(&mut queue, intent);
        drop(queue);

        let context = match repaint_context().lock() {
            Ok(context) => context,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(context) = context.as_ref() {
            context.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    fn enqueue(queue: &mut VecDeque<Intent>, intent: Intent) {
        if queue.len() < MAX_QUEUED_ACTIONS {
            queue.push_back(intent);
        }
    }

    fn actions() -> &'static Mutex<VecDeque<Intent>> {
        ACTIONS.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_QUEUED_ACTIONS)))
    }

    fn item_intents() -> &'static Mutex<HashMap<usize, Intent>> {
        ITEM_INTENTS.get_or_init(|| Mutex::new(HashMap::with_capacity(super::MAX_MENU_NODES)))
    }

    fn repaint_context() -> &'static Mutex<Option<egui::Context>> {
        REPAINT_CONTEXT.get_or_init(|| Mutex::new(None))
    }

    fn require_main_thread() -> Result<MainThreadMarker, String> {
        MainThreadMarker::new()
            .ok_or_else(|| "native menus must be accessed from the macOS main thread".to_owned())
    }

    fn target_class() -> Result<&'static AnyClass, String> {
        if let Some(class) = TARGET_CLASS.get() {
            return Ok(class);
        }

        if let Some(class) = AnyClass::get(TARGET_CLASS_NAME) {
            let _ = TARGET_CLASS.set(class);
            return Ok(class);
        }

        let mut builder = ClassBuilder::new(TARGET_CLASS_NAME, NSObject::class())
            .ok_or_else(|| "could not create the native menu target class".to_owned())?;
        // SAFETY: The selector has one object argument and the implementation
        // uses the corresponding Objective-C method ABI.
        unsafe {
            builder.add_method(
                sel!(performSparkLineMenuAction:),
                handle_menu_action as unsafe extern "C" fn(_, _, _),
            );
        }
        let class = builder.register();
        let _ = TARGET_CLASS.set(class);
        Ok(class)
    }

    fn make_target() -> Result<Retained<AnyObject>, String> {
        let class = target_class()?;
        // SAFETY: The dynamically registered class inherits NSObject and uses
        // NSObject's standard `new` initializer.
        let target = unsafe { msg_send_id![class, new] };
        Ok(target)
    }

    fn modifier_mask(shift: bool) -> NSEventModifierFlags {
        let mut mask = NSEventModifierFlags::NSEventModifierFlagCommand;
        if shift {
            mask |= NSEventModifierFlags::NSEventModifierFlagShift;
        }
        mask
    }

    fn icon_hash(bytes: &[u8]) -> u64 {
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        hasher.finish()
    }

    fn image_for(
        bytes: &Arc<[u8]>,
        images: &mut Vec<CachedImage>,
    ) -> Result<Retained<NSImage>, String> {
        let hash = icon_hash(bytes);
        if let Some(cached) = images
            .iter()
            .find(|cached| cached.hash == hash && cached.bytes.as_ref() == bytes.as_ref())
        {
            return Ok(cached.image.clone());
        }

        let data = NSData::with_bytes(bytes);
        let image = NSImage::initWithData(NSImage::alloc(), &data)
            .ok_or_else(|| "native menu icon is not a valid PNG image".to_owned())?;
        // SAFETY: NSImage uses logical point sizes; the decoded pixels remain
        // unchanged and are not converted to a template image.
        unsafe { image.setSize(NSSize::new(18.0, 18.0)) };
        if images.len() < super::MAX_MENU_NODES {
            images.push(CachedImage {
                hash,
                bytes: bytes.clone(),
                image: image.clone(),
            });
        }
        Ok(image)
    }

    fn set_icon(
        native: &NSMenuItem,
        icon: Option<&Arc<[u8]>>,
        images: &mut Vec<CachedImage>,
    ) -> Result<(), String> {
        let image = icon.map(|bytes| image_for(bytes, images)).transpose()?;
        // SAFETY: Native items and cached images are retained for the menu's
        // lifetime and this runs exclusively on the main thread.
        unsafe { native.setImage(image.as_deref()) };
        Ok(())
    }

    fn preload_icons(snapshot: &Snapshot, images: &mut Vec<CachedImage>) -> Result<(), String> {
        fn preload_items(items: &[Item], images: &mut Vec<CachedImage>) -> Result<(), String> {
            for item in items {
                if let Some(bytes) = item.icon_png.as_ref() {
                    image_for(bytes, images)?;
                }
                if let Some(submenu) = item.submenu.as_ref() {
                    preload_items(&submenu.items, images)?;
                }
            }
            Ok(())
        }

        if let Some(bytes) = snapshot.application_settings.icon_png.as_ref() {
            image_for(bytes, images)?;
        }
        for section in &snapshot.sections {
            preload_items(&section.items, images)?;
        }
        Ok(())
    }

    fn configure_item(
        native: &NSMenuItem,
        item: &Item,
        target: &AnyObject,
        images: &mut Vec<CachedImage>,
    ) -> Result<(), String> {
        let title = NSString::from_str(&item.title);
        let key = NSString::from_str(item.key);
        set_icon(native, item.icon_png.as_ref(), images)?;
        // SAFETY: All setters run on the main thread and receive retained
        // NSString values valid for the duration of each call.
        unsafe {
            native.setTitle(&title);
            native.setKeyEquivalent(&key);
            native.setEnabled(item.enabled);
            native.setState(if item.checked.unwrap_or(false) {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            if let Some(action) = item.action {
                native.setAction(Some(sel!(performSparkLineMenuAction:)));
                native.setTarget(Some(target));
                native.setTag(action as isize);
            } else {
                native.setAction(None);
                native.setTarget(None);
                native.setTag(0);
            }
        }
        native.setKeyEquivalentModifierMask(modifier_mask(item.shift));
        Ok(())
    }

    fn make_native_item(
        item: &Item,
        target: &AnyObject,
        images: &mut Vec<CachedImage>,
        mtm: MainThreadMarker,
    ) -> Result<NativeItem, String> {
        let native = NSMenuItem::new(mtm);
        configure_item(&native, item, target, images)?;
        let submenu = item
            .submenu
            .as_ref()
            .map(|section| make_branch(section, target, images, mtm))
            .transpose()?;
        if let Some(branch) = submenu.as_ref() {
            native.setSubmenu(Some(&branch.menu));
        }
        Ok(NativeItem {
            action: item.action,
            item: native,
            submenu,
        })
    }

    fn make_branch(
        section: &Section,
        target: &AnyObject,
        images: &mut Vec<CachedImage>,
        mtm: MainThreadMarker,
    ) -> Result<NativeBranch, String> {
        let menu = NSMenu::new(mtm);
        let title = NSString::from_str(&section.title);
        // SAFETY: Native menu objects are created and configured on the main
        // thread and AppKit copies the supplied title.
        unsafe {
            menu.setTitle(&title);
            menu.setAutoenablesItems(false);
        }

        let mut items = Vec::with_capacity(section.items.len());
        for item in &section.items {
            if item.separator_before {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            let native = make_native_item(item, target, images, mtm)?;
            menu.addItem(&native.item);
            items.push(native);
        }
        Ok(NativeBranch {
            key: section.key,
            menu,
            items,
        })
    }

    fn make_section(
        section: &Section,
        target: &AnyObject,
        images: &mut Vec<CachedImage>,
        mtm: MainThreadMarker,
    ) -> Result<NativeSection, String> {
        let root = NSMenuItem::new(mtm);
        let branch = make_branch(section, target, images, mtm)?;
        let title = NSString::from_str(&section.title);
        // SAFETY: Section titles are configured on the main thread.
        unsafe { root.setTitle(&title) };
        root.setSubmenu(Some(&branch.menu));
        Ok(NativeSection {
            key: section.key,
            root,
            menu: branch.menu,
            items: branch.items,
        })
    }

    fn items_shape_matches(native: &[NativeItem], previous: &[Item], requested: &[Item]) -> bool {
        native.len() == requested.len()
            && previous.len() == requested.len()
            && native
                .iter()
                .zip(previous)
                .zip(requested)
                .all(|((native, previous), requested)| {
                    native.action == requested.action
                        && previous.key == requested.key
                        && previous.shift == requested.shift
                        && previous.separator_before == requested.separator_before
                        && match (
                            native.submenu.as_ref(),
                            previous.submenu.as_ref(),
                            requested.submenu.as_ref(),
                        ) {
                            (None, None, None) => true,
                            (Some(native), Some(previous), Some(requested)) => {
                                native.key == requested.key
                                    && items_shape_matches(
                                        &native.items,
                                        &previous.items,
                                        &requested.items,
                                    )
                            }
                            _ => false,
                        }
                })
    }

    fn snapshot_shape_matches(native: &NativeMenu, snapshot: &Snapshot) -> bool {
        native.sections.len() == snapshot.sections.len()
            && native.snapshot.sections.len() == snapshot.sections.len()
            && native
                .sections
                .iter()
                .zip(&native.snapshot.sections)
                .zip(&snapshot.sections)
                .all(|((native, previous), requested)| {
                    native.key == requested.key
                        && items_shape_matches(&native.items, &previous.items, &requested.items)
                })
            && native.snapshot.application_settings.action == snapshot.application_settings.action
            && native.snapshot.application_settings.key == snapshot.application_settings.key
            && native.snapshot.application_settings.shift == snapshot.application_settings.shift
            && native.snapshot.application_settings.separator_before
                == snapshot.application_settings.separator_before
    }

    fn synchronize_native_item(
        native: &NativeItem,
        previous: &Item,
        requested: &Item,
        images: &mut Vec<CachedImage>,
    ) -> Result<(), String> {
        debug_assert_eq!(native.action, requested.action);
        if previous.icon_png != requested.icon_png {
            set_icon(&native.item, requested.icon_png.as_ref(), images)?;
        }
        if previous.title != requested.title {
            let title = NSString::from_str(&requested.title);
            // SAFETY: Synchronization is restricted to the main thread.
            unsafe { native.item.setTitle(&title) };
        }
        if previous.enabled != requested.enabled {
            // SAFETY: Synchronization is restricted to the main thread.
            unsafe { native.item.setEnabled(requested.enabled) };
        }
        if previous.checked != requested.checked {
            // SAFETY: Synchronization is restricted to the main thread.
            unsafe {
                native.item.setState(if requested.checked.unwrap_or(false) {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
        }
        if let (Some(native), Some(previous), Some(requested)) = (
            native.submenu.as_ref(),
            previous.submenu.as_ref(),
            requested.submenu.as_ref(),
        ) {
            synchronize_branch(native, previous, requested, images)?;
        }
        Ok(())
    }

    fn synchronize_branch(
        native: &NativeBranch,
        previous: &Section,
        requested: &Section,
        images: &mut Vec<CachedImage>,
    ) -> Result<(), String> {
        if previous.title != requested.title {
            let title = NSString::from_str(&requested.title);
            // SAFETY: Synchronization is restricted to the main thread.
            unsafe { native.menu.setTitle(&title) };
        }
        for ((native_item, previous_item), requested_item) in native
            .items
            .iter()
            .zip(&previous.items)
            .zip(&requested.items)
        {
            synchronize_native_item(native_item, previous_item, requested_item, images)?;
        }
        Ok(())
    }

    fn update_sections(native: &mut NativeMenu, snapshot: &Snapshot) -> Result<(), String> {
        for ((native_section, previous_section), requested_section) in native
            .sections
            .iter()
            .zip(&native.snapshot.sections)
            .zip(&snapshot.sections)
        {
            if previous_section.title != requested_section.title {
                let title = NSString::from_str(&requested_section.title);
                // SAFETY: Synchronization is restricted to the main thread.
                unsafe {
                    native_section.root.setTitle(&title);
                    native_section.menu.setTitle(&title);
                }
            }
            for ((native_item, previous_item), requested_item) in native_section
                .items
                .iter()
                .zip(&previous_section.items)
                .zip(&requested_section.items)
            {
                synchronize_native_item(
                    native_item,
                    previous_item,
                    requested_item,
                    &mut native.images,
                )?;
            }
        }
        synchronize_native_item(
            &native.settings_item,
            &native.snapshot.application_settings,
            &snapshot.application_settings,
            &mut native.images,
        )?;
        native.snapshot = snapshot.clone();
        refresh_item_intents(native);
        Ok(())
    }

    fn remove_sections(native: &mut NativeMenu) {
        for section in native.sections.drain(..) {
            // SAFETY: The retained root is currently owned by this menu and
            // removal happens on the main thread.
            unsafe { native.main_menu.removeItem(&section.root) };
        }
    }

    fn rebuild_sections(
        native: &mut NativeMenu,
        snapshot: &Snapshot,
        mtm: MainThreadMarker,
    ) -> Result<(), String> {
        let sections = snapshot
            .sections
            .iter()
            .map(|section| make_section(section, &native.target, &mut native.images, mtm))
            .collect::<Result<Vec<_>, _>>()?;
        remove_sections(native);
        native.sections = sections;
        for section in &native.sections {
            native.main_menu.addItem(&section.root);
        }
        let help = native
            .sections
            .iter()
            .find(|section| section.key == "help")
            .map(|section| section.menu.as_ref());
        // SAFETY: AppKit's Help-menu registration must be changed on the main
        // thread; `help` is retained by `native.sections`.
        unsafe { NSApplication::sharedApplication(mtm).setHelpMenu(help) };
        Ok(())
    }

    fn insert_settings_item(application_menu: &NSMenu, item: &NSMenuItem) {
        // Winit creates About at index 0 followed by a separator. Inserting at
        // index 1 preserves About, Services, Hide and Quit while placing
        // Settings in the conventional application-menu position.
        let count = unsafe { application_menu.numberOfItems() };
        let index = if count > 0 { 1 } else { 0 };
        // SAFETY: `index` is within the inclusive insertion range.
        unsafe { application_menu.insertItem_atIndex(item, index) };
    }

    pub(super) fn install(context: &egui::Context, snapshot: &Snapshot) -> Result<bool, String> {
        let mtm = require_main_thread()?;
        {
            let mut repaint = match repaint_context().lock() {
                Ok(repaint) => repaint,
                Err(poisoned) => poisoned.into_inner(),
            };
            *repaint = Some(context.clone());
        }

        let mut result = Ok(true);
        NATIVE_MENU.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(native) = slot.as_mut() {
                if native.snapshot != *snapshot {
                    if let Err(error) = preload_icons(snapshot, &mut native.images) {
                        result = Err(error);
                        return;
                    }
                    if snapshot_shape_matches(native, snapshot) {
                        if let Err(error) = update_sections(native, snapshot) {
                            result = Err(error);
                        }
                    } else {
                        if let Err(error) = rebuild_sections(native, snapshot, mtm) {
                            result = Err(error);
                            return;
                        }
                        if let Err(error) = configure_item(
                            &native.settings_item.item,
                            &snapshot.application_settings,
                            &native.target,
                            &mut native.images,
                        ) {
                            result = Err(error);
                            return;
                        }
                        native.snapshot = snapshot.clone();
                        refresh_item_intents(native);
                    }
                }
                return;
            }

            let application = NSApplication::sharedApplication(mtm);
            // SAFETY: AppKit menu access is confined to its main thread.
            let Some(main_menu) = (unsafe { application.mainMenu() }) else {
                result = Err("macOS application menu is not available yet".to_owned());
                return;
            };
            let Some(application_root) = (unsafe { main_menu.itemAtIndex(0) }) else {
                result = Err("macOS application submenu is missing".to_owned());
                return;
            };
            let Some(application_menu) = (unsafe { application_root.submenu() }) else {
                result = Err("macOS application submenu is missing".to_owned());
                return;
            };
            let target = match make_target() {
                Ok(target) => target,
                Err(error) => {
                    result = Err(error);
                    return;
                }
            };
            let mut images = Vec::new();
            if let Err(error) = preload_icons(snapshot, &mut images) {
                result = Err(error);
                return;
            }
            let settings =
                match make_native_item(&snapshot.application_settings, &target, &mut images, mtm) {
                    Ok(settings) => settings,
                    Err(error) => {
                        result = Err(error);
                        return;
                    }
                };
            insert_settings_item(&application_menu, &settings.item);

            let previous_help_menu = unsafe { application.helpMenu() };
            let mut native = NativeMenu {
                main_menu,
                application_menu,
                previous_help_menu,
                target,
                settings_item: settings,
                sections: Vec::new(),
                images,
                snapshot: snapshot.clone(),
            };
            if let Err(error) = rebuild_sections(&mut native, snapshot, mtm) {
                // SAFETY: Settings was inserted by this partially constructed
                // bridge and must not survive a failed installation.
                unsafe {
                    native
                        .application_menu
                        .removeItem(&native.settings_item.item)
                };
                result = Err(error);
                return;
            }
            refresh_item_intents(&native);
            *slot = Some(native);
        });
        if result.is_err() {
            match repaint_context().lock() {
                Ok(mut context) => *context = None,
                Err(poisoned) => *poisoned.into_inner() = None,
            }
        }
        result
    }

    pub(super) fn synchronize(snapshot: &Snapshot) -> Result<(), String> {
        let mtm = require_main_thread()?;
        let mut result = Ok(());
        NATIVE_MENU.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(native) = slot.as_mut() else {
                result = Err("native menus have not been installed".to_owned());
                return;
            };
            if native.snapshot == *snapshot {
                return;
            }
            if let Err(error) = preload_icons(snapshot, &mut native.images) {
                result = Err(error);
                return;
            }
            if snapshot_shape_matches(native, snapshot) {
                if let Err(error) = update_sections(native, snapshot) {
                    result = Err(error);
                }
            } else {
                if let Err(error) = rebuild_sections(native, snapshot, mtm) {
                    result = Err(error);
                    return;
                }
                if let Err(error) = configure_item(
                    &native.settings_item.item,
                    &snapshot.application_settings,
                    &native.target,
                    &mut native.images,
                ) {
                    result = Err(error);
                    return;
                }
                native.snapshot = snapshot.clone();
                refresh_item_intents(native);
            }
        });
        result
    }

    pub(super) fn take_actions() -> Vec<Intent> {
        let mut queue = match actions().lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        queue.drain(..).collect()
    }

    pub(super) fn unregister() {
        if let Ok(mtm) = require_main_thread() {
            NATIVE_MENU.with(|slot| {
                let Some(mut native) = slot.borrow_mut().take() else {
                    return;
                };
                remove_sections(&mut native);
                // SAFETY: The Settings item was inserted by this bridge and is
                // removed from its original application menu on the main thread.
                unsafe {
                    native
                        .application_menu
                        .removeItem(&native.settings_item.item);
                    NSApplication::sharedApplication(mtm)
                        .setHelpMenu(native.previous_help_menu.as_deref());
                }
            });
        }

        match actions().lock() {
            Ok(mut queue) => queue.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
        match item_intents().lock() {
            Ok(mut intents) => intents.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
        match repaint_context().lock() {
            Ok(mut context) => *context = None,
            Err(poisoned) => *poisoned.into_inner() = None,
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn callback_queue_is_bounded_ordered_and_tags_are_closed() {
            let mut queue = VecDeque::new();
            let undo = Intent {
                action: Action::Undo,
                target: Some(41),
                revision: Some(9),
            };
            let redo = Intent {
                action: Action::Redo,
                target: None,
                revision: None,
            };
            enqueue(&mut queue, undo);
            for _ in 0..100 {
                enqueue(&mut queue, redo);
            }
            assert_eq!(queue.len(), MAX_QUEUED_ACTIONS);
            assert_eq!(queue.pop_front(), Some(undo));
            assert!(queue.into_iter().all(|intent| intent == redo));
            for action in Action::ALL {
                assert_eq!(Action::from_tag(*action as isize), Some(*action));
            }
            assert_eq!(Action::from_tag(0), None);
            assert_eq!(
                Action::from_tag(Action::ALL.last().unwrap().to_owned() as isize + 1),
                None
            );
            assert_eq!(icon_hash(b"same PNG bytes"), icon_hash(b"same PNG bytes"));
            assert_ne!(icon_hash(b"first PNG"), icon_hash(b"second PNG"));

            let metadata = HashMap::from([(73, undo)]);
            assert_eq!(
                validated_intent(&metadata, 73, Action::Undo as isize),
                Some(undo)
            );
            assert_eq!(validated_intent(&metadata, 73, Action::Redo as isize), None);
            assert_eq!(validated_intent(&metadata, 74, Action::Undo as isize), None);
        }
    }
}

/// Installs SparkLine's native menu entries while preserving the host menu.
///
/// Returns `Ok(true)` when a native macOS menu was installed and `Ok(false)`
/// on platforms that use the in-window fallback.
pub fn install(context: &egui::Context, snapshot: &Snapshot) -> Result<bool, String> {
    validate_snapshot(snapshot)?;
    #[cfg(target_os = "macos")]
    {
        macos::install(context, snapshot)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (context, snapshot);
        Ok(false)
    }
}

/// Synchronizes mutable menu presentation without rebuilding unchanged menus.
pub fn synchronize(snapshot: &Snapshot) -> Result<(), String> {
    validate_snapshot(snapshot)?;
    #[cfg(target_os = "macos")]
    {
        macos::synchronize(snapshot)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = snapshot;
        Ok(())
    }
}

/// Drains native menu actions for validation and dispatch by the UI thread.
pub fn take_actions() -> Vec<Intent> {
    #[cfg(target_os = "macos")]
    {
        macos::take_actions()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// Removes entries owned by SparkLine and restores the previous Help menu.
pub fn unregister() {
    #[cfg(target_os = "macos")]
    macos::unregister();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(action: Action) -> Item {
        Item {
            action: Some(action),
            target: None,
            revision: None,
            title: format!("{action:?}"),
            enabled: true,
            checked: None,
            key: "",
            shift: false,
            separator_before: false,
            submenu: None,
            icon_png: None,
        }
    }

    fn group(title: &str, items: Vec<Item>) -> Item {
        Item {
            action: None,
            target: None,
            revision: None,
            title: title.to_owned(),
            enabled: true,
            checked: None,
            key: "",
            shift: false,
            separator_before: false,
            submenu: Some(Section {
                key: "group",
                title: title.to_owned(),
                items,
            }),
            icon_png: None,
        }
    }

    fn snapshot(items: Vec<Item>) -> Snapshot {
        Snapshot {
            sections: vec![Section {
                key: "file",
                title: "File".to_owned(),
                items,
            }],
            application_settings: leaf(Action::Settings),
        }
    }

    #[test]
    fn action_ids_are_contiguous_and_round_trip_without_transmute() {
        for (index, action) in Action::ALL.iter().copied().enumerate() {
            let tag = index as isize + 1;
            assert_eq!(action as isize, tag);
            assert_eq!(Action::from_tag(tag), Some(action));
        }
        assert_eq!(Action::from_tag(0), None);
        assert_eq!(Action::from_tag(Action::ALL.len() as isize + 1), None);
    }

    #[test]
    fn actions_walks_nested_leaves_in_menu_order() {
        let snapshot = snapshot(vec![
            leaf(Action::New),
            group(
                "Import",
                vec![
                    leaf(Action::ImportSvg),
                    group("Images", vec![leaf(Action::ImportImage)]),
                ],
            ),
        ]);
        let actions: Vec<_> = snapshot
            .actions()
            .into_iter()
            .map(|item| item.action.unwrap())
            .collect();
        assert_eq!(
            actions,
            vec![
                Action::Settings,
                Action::New,
                Action::ImportSvg,
                Action::ImportImage
            ]
        );
    }

    #[test]
    fn dynamic_leaf_preserves_frozen_target_and_revision() {
        let mut page = leaf(Action::SelectPage);
        page.target = Some(42);
        page.revision = Some(7);
        let snapshot = snapshot(vec![page]);
        let item = snapshot
            .actions()
            .into_iter()
            .find(|item| item.action == Some(Action::SelectPage))
            .unwrap();
        assert_eq!(item.target, Some(42));
        assert_eq!(item.revision, Some(7));
    }

    #[test]
    fn validation_rejects_ambiguous_and_unreasonable_trees() {
        let mut ambiguous = leaf(Action::New);
        ambiguous.submenu = Some(Section {
            key: "nested",
            title: "Nested".to_owned(),
            items: vec![leaf(Action::Open)],
        });
        assert!(validate_snapshot(&snapshot(vec![ambiguous])).is_err());

        let mut nested = leaf(Action::Open);
        for depth in 0..MAX_MENU_DEPTH {
            nested = group(if depth == 0 { "root" } else { "nested" }, vec![nested]);
        }
        assert!(validate_snapshot(&snapshot(vec![nested])).is_err());

        let too_many = (0..MAX_MENU_NODES).map(|_| leaf(Action::New)).collect();
        assert!(validate_snapshot(&snapshot(too_many)).is_err());
    }
}
