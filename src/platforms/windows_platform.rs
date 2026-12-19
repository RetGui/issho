use alloc::boxed::Box;
use alloc::rc::Rc;

use core::cell::{Cell, OnceCell};
use core::ops::Range;
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use smallvec::SmallVec;

use windows::Win32::Foundation::{
    E_INVALIDARG, E_OUTOFMEMORY, HWND as WindowHandle, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, SAFEARRAY,
};
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4, VT_R8, VT_UNKNOWN};
use windows::Win32::UI::Accessibility::{
    Assertive as UiaAssertive, ExpandCollapseState, IExpandCollapseProvider,
    IExpandCollapseProvider_Impl, IInvokeProvider, IInvokeProvider_Impl,
    IRawElementProviderFragment, IRawElementProviderFragment_Impl, IRawElementProviderFragmentRoot,
    IRawElementProviderFragmentRoot_Impl, IRawElementProviderSimple,
    IRawElementProviderSimple_Impl, IScrollItemProvider, IScrollItemProvider_Impl, IScrollProvider,
    IScrollProvider_Impl, ISelectionItemProvider, ISelectionItemProvider_Impl, ISelectionProvider,
    ISelectionProvider_Impl, ITextProvider, ITextProvider_Impl, ITextRangeProvider,
    ITextRangeProvider_Impl, IToggleProvider, IToggleProvider_Impl, NavigateDirection,
    NavigateDirection_FirstChild, NavigateDirection_LastChild, NavigateDirection_NextSibling,
    NavigateDirection_Parent, NavigateDirection_PreviousSibling, Off as UiaOff,
    Polite as UiaPolite, ProviderOptions, ProviderOptions_ServerSideProvider,
    ProviderOptions_UseComThreading, ScrollAmount, ScrollAmount_LargeDecrement,
    ScrollAmount_LargeIncrement, ScrollAmount_NoAmount, ScrollAmount_SmallDecrement,
    ScrollAmount_SmallIncrement, SupportedTextSelection, SupportedTextSelection_Single,
    TextPatternRangeEndpoint, TextUnit, TextUnit_Character, ToggleState, ToggleState_Off,
    ToggleState_On, UIA_AutomationFocusChangedEventId, UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId,
    UIA_E_ELEMENTNOTAVAILABLE, UIA_EVENT_ID, UIA_EditControlTypeId, UIA_ExpandCollapsePatternId,
    UIA_FrameworkIdPropertyId, UIA_GroupControlTypeId, UIA_HasKeyboardFocusPropertyId,
    UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId, UIA_Invoke_InvokedEventId,
    UIA_InvokePatternId, UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId,
    UIA_IsEnabledPropertyId, UIA_IsKeyboardFocusablePropertyId, UIA_IsOffscreenPropertyId, UIA_ListControlTypeId,
    UIA_ListItemControlTypeId, UIA_LiveRegionChangedEventId, UIA_LiveSettingPropertyId,
    UIA_MenuControlTypeId, UIA_MenuItemControlTypeId, UIA_NamePropertyId,
    UIA_NativeWindowHandlePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID, UIA_PaneControlTypeId,
    UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId, UIA_ScrollBarControlTypeId,
    UIA_ScrollItemPatternId, UIA_ScrollPatternId, UIA_ScrollPatternNoScroll,
    UIA_SelectionItem_ElementAddedToSelectionEventId,
    UIA_SelectionItem_ElementRemovedFromSelectionEventId, UIA_SelectionItem_ElementSelectedEventId,
    UIA_SelectionItemPatternId, UIA_SelectionPatternId, UIA_SeparatorControlTypeId,
    UIA_SliderControlTypeId, UIA_TEXTATTRIBUTE_ID, UIA_TabControlTypeId, UIA_TabItemControlTypeId,
    UIA_TextControlTypeId, UIA_TextPatternId, UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId,
    UIA_ToolBarControlTypeId, UIA_TreeControlTypeId, UIA_TreeItemControlTypeId,
    UIA_ValueValuePropertyId, UIA_WindowControlTypeId, UiaAppendRuntimeId, UiaHostProviderFromHwnd,
    UiaPoint, UiaRaiseAutomationEvent, UiaRaiseAutomationPropertyChangedEvent, UiaRect,
    UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows::Win32::UI::Accessibility::{
    ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded, ExpandCollapseState_LeafNode,
    ExpandCollapseState_PartiallyExpanded, HeadingLevel1, StructureChangeType_ChildrenInvalidated,
    SupportedTextSelection_Multiple, SupportedTextSelection_None, TextUnit_Document,
    TextUnit_Format, TextUnit_Line, TextUnit_Page, TextUnit_Paragraph, TextUnit_Word,
    UIA_AriaPropertiesPropertyId, UIA_AriaRolePropertyId, UIA_E_NOTSUPPORTED,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_FullDescriptionPropertyId,
    UIA_HeadingLevelPropertyId, UIA_LocalizedControlTypePropertyId, UIA_SelectionItemIsSelectedPropertyId,
    UiaClientsAreListening, UiaRaiseStructureChangedEvent,
};
use windows::Win32::UI::Accessibility::{
    IGridItemProvider, IGridItemProvider_Impl, IGridProvider, IGridProvider_Impl,
    ITableItemProvider, ITableItemProvider_Impl, ITableProvider, ITableProvider_Impl,
    RowOrColumnMajor, RowOrColumnMajor_RowMajor, UIA_CalendarControlTypeId,
    UIA_CustomLandmarkTypeId, UIA_DataItemControlTypeId, UIA_E_ELEMENTNOTENABLED,
    UIA_GridItemPatternId, UIA_GridPatternId, UIA_HeaderItemControlTypeId,
    UIA_LandmarkTypePropertyId, UIA_LocalizedLandmarkTypePropertyId, UIA_MainLandmarkTypeId,
    UIA_NavigationLandmarkTypeId, UIA_TableItemPatternId, UIA_TablePatternId,
};
use windows::Win32::UI::Accessibility::{
    IRangeValueProvider, IRangeValueProvider_Impl, UIA_E_INVALIDOPERATION,
    UIA_IsRangeValuePatternAvailablePropertyId, UIA_RangeValueIsReadOnlyPropertyId,
    UIA_RangeValueLargeChangePropertyId, UIA_RangeValueMaximumPropertyId,
    UIA_RangeValueMinimumPropertyId, UIA_RangeValuePatternId, UIA_RangeValueSmallChangePropertyId,
    UIA_RangeValueValuePropertyId,
};
use windows::Win32::UI::Accessibility::{
    IValueProvider, IValueProvider_Impl, UIA_IsValuePatternAvailablePropertyId,
    UIA_ValueIsReadOnlyPropertyId, UIA_ValuePatternId,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, WM_GETOBJECT, WM_NCDESTROY};
use windows::core::{BSTR, IUnknown, IUnknownImpl, Interface, implement};
use windows_core::{BOOL, Ref};

use crate::ExpandCollapseState::ExpandCollapseState as NodeExpandCollapseState;
use crate::access_tree::WeakAccessTree;
use crate::access_window::AccessNodeContext;
use crate::platforms::AccessPlatform;
use crate::platforms::calendar::{CalendarGrid, calendar_for};
use crate::{
    AccessEvent, AccessKey, AccessProperty, AccessPropertyValue, AccessRect, AccessTree,
    AccessWindow, LiveSetting, RangeValue, Role, ScrollData, ScrollEvent, SelectionData,
};

// https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-providersoverview

static NEXT_PLATFORM_ID: AtomicUsize = AtomicUsize::new(1);

fn string_variant(value: &str) -> VARIANT {
    BSTR::from(value).into()
}

fn i32_variant(value: i32) -> VARIANT {
    value.into()
}

fn bool_variant(value: bool) -> VARIANT {
    value.into()
}

fn read_only_value<U: AccessNodeContext>(node: &crate::AccessNode<U>) -> Option<&str> {
    if node.is_select_only_combo_box() {
        return Some(node.value());
    }
    // https://www.w3.org/TR/core-aam-1.2/#aria-valuetext
    // A range can expose a human-readable Value alongside its numeric RangeValue.
    node.value_text()
}

const fn uia_property_id(property: AccessProperty) -> UIA_PROPERTY_ID {
    match property {
        AccessProperty::Name => UIA_NamePropertyId,
        AccessProperty::Value => UIA_ValueValuePropertyId,
        AccessProperty::RangeValue => UIA_RangeValueValuePropertyId,
        AccessProperty::RangeMinimum => UIA_RangeValueMinimumPropertyId,
        AccessProperty::RangeMaximum => UIA_RangeValueMaximumPropertyId,
        AccessProperty::RangeSmallChange => UIA_RangeValueSmallChangePropertyId,
        AccessProperty::RangeLargeChange => UIA_RangeValueLargeChangePropertyId,
        AccessProperty::RangeReadOnly => UIA_RangeValueIsReadOnlyPropertyId,
        AccessProperty::Checked => UIA_ToggleToggleStatePropertyId,
        AccessProperty::Expanded => UIA_ExpandCollapseExpandCollapseStatePropertyId,
    }
}

fn uia_property_variant(
    property: AccessProperty,
    value: AccessPropertyValue<'_>,
) -> Option<VARIANT> {
    match (property, value) {
        (AccessProperty::Name | AccessProperty::Value, AccessPropertyValue::Text(value)) => {
            Some(string_variant(value))
        }
        (
            AccessProperty::RangeValue
            | AccessProperty::RangeMinimum
            | AccessProperty::RangeMaximum
            | AccessProperty::RangeSmallChange
            | AccessProperty::RangeLargeChange,
            AccessPropertyValue::Number(value),
        ) => Some(value.into()),
        (AccessProperty::RangeReadOnly, AccessPropertyValue::Bool(value)) => {
            Some(bool_variant(value))
        }
        (AccessProperty::Checked, AccessPropertyValue::Bool(value)) => {
            Some(i32_variant(uia_toggle_state(value).0))
        }
        (AccessProperty::Expanded, AccessPropertyValue::Expanded(state)) => {
            Some(i32_variant(uia_expansion(state).0))
        }
        _ => None,
    }
}

const fn control_type(role: Role) -> i32 {
    match role {
        Role::Window => UIA_WindowControlTypeId.0,
        Role::GenericContainer => UIA_PaneControlTypeId.0,
        Role::Group | Role::Navigation | Role::Main | Role::Region | Role::Status => {
            UIA_GroupControlTypeId.0
        }
        Role::Calendar => UIA_CalendarControlTypeId.0,
        Role::Row | Role::GridCell => UIA_DataItemControlTypeId.0,
        Role::ColumnHeader => UIA_HeaderItemControlTypeId.0,
        Role::Button => UIA_ButtonControlTypeId.0,
        Role::CheckBox => UIA_CheckBoxControlTypeId.0,
        Role::ComboBox => UIA_ComboBoxControlTypeId.0,
        Role::Label | Role::Heading => UIA_TextControlTypeId.0,
        Role::Link => UIA_HyperlinkControlTypeId.0,
        Role::Image => UIA_ImageControlTypeId.0,
        Role::TextInput | Role::TextArea => UIA_EditControlTypeId.0,
        Role::List | Role::ListBox | Role::RadioGroup => UIA_ListControlTypeId.0,
        Role::ListItem | Role::Option => UIA_ListItemControlTypeId.0,
        Role::Menu => UIA_MenuControlTypeId.0,
        Role::MenuItem => UIA_MenuItemControlTypeId.0,
        Role::ProgressBar => UIA_ProgressBarControlTypeId.0,
        Role::RadioButton => UIA_RadioButtonControlTypeId.0,
        Role::ScrollBar => UIA_ScrollBarControlTypeId.0,
        Role::Slider => UIA_SliderControlTypeId.0,
        Role::TabList => UIA_TabControlTypeId.0,
        Role::Tab => UIA_TabItemControlTypeId.0,
        Role::ToolBar => UIA_ToolBarControlTypeId.0,
        Role::Tree => UIA_TreeControlTypeId.0,
        Role::TreeItem => UIA_TreeItemControlTypeId.0,
        Role::Separator => UIA_SeparatorControlTypeId.0,
    }
}

fn is_content_element(role: Role) -> bool {
    role != Role::GenericContainer
}

fn uia_focus<T: AccessWindow, U: AccessNodeContext>(
    tree: &AccessTree<T, U>,
    root: AccessKey,
) -> Option<AccessKey> {
    tree.navigation_target(tree.get_focus(root)?)
}

fn uia_live_setting(live_setting: LiveSetting) -> i32 {
    match live_setting {
        LiveSetting::Off => UiaOff.0,
        LiveSetting::Polite => UiaPolite.0,
        LiveSetting::Assertive => UiaAssertive.0,
    }
}

fn uia_toggle_state(checked: bool) -> ToggleState {
    if checked {
        ToggleState_On
    } else {
        ToggleState_Off
    }
}

fn uia_expansion(state: NodeExpandCollapseState) -> ExpandCollapseState {
    match state {
        NodeExpandCollapseState::Collapsed => ExpandCollapseState_Collapsed,
        NodeExpandCollapseState::Expanded => ExpandCollapseState_Expanded,
        NodeExpandCollapseState::PartiallyExpanded => ExpandCollapseState_PartiallyExpanded,
        NodeExpandCollapseState::LeafNode => ExpandCollapseState_LeafNode,
    }
}

fn get_window_handle<T: HasWindowHandle>(window: &T) -> windows_core::Result<WindowHandle> {
    let raw_window = window
        .window_handle()
        .map_err(|_| windows_core::Error::from_hresult(E_INVALIDARG))?;
    let RawWindowHandle::Win32(win32) = raw_window.as_raw() else {
        return Err(windows_core::Error::from_hresult(E_INVALIDARG));
    };

    Ok(WindowHandle(win32.hwnd.get() as *mut _))
}

fn element_not_available() -> windows_core::Error {
    windows_core::Error::from_hresult(windows_core::HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

fn pattern_not_supported() -> windows_core::Error {
    windows_core::Error::from_hresult(windows_core::HRESULT(UIA_E_NOTSUPPORTED as i32))
}

fn find_selection_group<T: AccessWindow, U: AccessNodeContext>(
    access_tree: &AccessTree<T, U>,
    selection_item: AccessKey,
) -> windows_core::Result<AccessKey> {
    let node = access_tree
        .get_node(selection_item)
        .ok_or_else(element_not_available)?;
    if !matches!(
        node.selection_data(),
        Some(SelectionData::SelectionGroupItem(_))
    ) {
        return Err(pattern_not_supported());
    }
    drop(node);

    let mut ancestor = access_tree.get_parent(selection_item);
    while let Some(candidate) = ancestor {
        let node = access_tree
            .get_node(candidate)
            .ok_or_else(element_not_available)?;
        if matches!(
            node.selection_data(),
            Some(SelectionData::SelectionGroup(_))
        ) {
            return Ok(candidate);
        }
        drop(node);
        ancestor = access_tree.get_parent(candidate);
    }

    Err(pattern_not_supported())
}

fn selected_items_in_group<T: AccessWindow, U: AccessNodeContext>(
    access_tree: &AccessTree<T, U>,
    selection_group: AccessKey,
) -> windows_core::Result<SmallVec<[AccessKey; 4]>> {
    let node = access_tree
        .get_node(selection_group)
        .ok_or_else(element_not_available)?;
    if !matches!(
        node.selection_data(),
        Some(SelectionData::SelectionGroup(_))
    ) {
        return Err(pattern_not_supported());
    }
    drop(node);

    let mut selected_items = SmallVec::new();
    let mut pending = SmallVec::<[AccessKey; 16]>::new();
    if let Some(first_child) = access_tree.get_first_child(selection_group) {
        pending.push(first_child);
    }

    while let Some(candidate) = pending.pop() {
        if let Some(next_sibling) = access_tree.get_next_sibling(candidate) {
            pending.push(next_sibling);
        }

        let node = access_tree
            .get_node(candidate)
            .ok_or_else(element_not_available)?;
        if node.hidden() {
            continue;
        }
        let is_nested_group = matches!(
            node.selection_data(),
            Some(SelectionData::SelectionGroup(_))
        );
        if matches!(
            node.selection_data(),
            Some(SelectionData::SelectionGroupItem(item)) if item.is_selected
        ) {
            selected_items.push(candidate);
        }
        drop(node);

        if !is_nested_group && let Some(first_child) = access_tree.get_first_child(candidate) {
            pending.push(first_child);
        }
    }

    Ok(selected_items)
}

fn raise_selection_item_events(
    previous: &[AccessKey],
    current: &[AccessKey],
    mut raise: impl FnMut(AccessKey, UIA_EVENT_ID) -> windows_core::Result<()>,
) -> windows_core::Result<()> {
    if previous == current {
        return Ok(());
    }

    if let [selected] = current {
        return raise(*selected, UIA_SelectionItem_ElementSelectedEventId);
    }

    for added in current.iter().filter(|item| !previous.contains(item)) {
        raise(*added, UIA_SelectionItem_ElementAddedToSelectionEventId)?;
    }
    for removed in previous.iter().filter(|item| !current.contains(item)) {
        raise(
            *removed,
            UIA_SelectionItem_ElementRemovedFromSelectionEventId,
        )?;
    }

    Ok(())
}

fn root_window_handle<T: AccessWindow, U: AccessNodeContext>(
    access_tree: &AccessTree<T, U>,
    root: AccessKey,
) -> windows_core::Result<WindowHandle> {
    let window = access_tree
        .get_root_window(root)
        .ok_or_else(element_not_available)?;
    get_window_handle(&window)
}

fn client_origin(window_handle: WindowHandle) -> windows_core::Result<POINT> {
    let mut origin = POINT::default();
    unsafe { ClientToScreen(window_handle, &mut origin) }.ok()?;
    Ok(origin)
}

fn screen_rect(rect: AccessRect, origin: POINT) -> UiaRect {
    UiaRect {
        left: rect.x + f64::from(origin.x),
        top: rect.y + f64::from(origin.y),
        width: rect.width,
        height: rect.height,
    }
}

fn uia_rect(rect: RECT) -> UiaRect {
    UiaRect {
        left: f64::from(rect.left),
        top: f64::from(rect.top),
        width: f64::from(rect.right - rect.left),
        height: f64::from(rect.bottom - rect.top),
    }
}

fn window_bounding_rect(window_handle: WindowHandle) -> windows_core::Result<UiaRect> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(window_handle, &mut rect) }?;
    Ok(uia_rect(rect))
}

fn window_point(x: f64, y: f64, origin: POINT) -> (f64, f64) {
    (x - f64::from(origin.x), y - f64::from(origin.y))
}

/// State shared by a Windows platform instance, its window subclasses, and its COM providers.
///
/// Sharing this state keeps the platform's COM apartment initialized for as long as any object
/// created by the platform may still receive UI Automation calls. The apartment guard is stored
/// once, when the platform is first registered.
struct WindowsPlatformState {
    /// Process-local identifier used to correlate platform lifecycle log messages.
    id: usize,
    /// Guard for the platform's successful COM initialization, if it has been registered.
    com_apartment: OnceCell<ComApartment>,
    focus_request: Cell<Option<u64>>,
}

/// RAII guard that balances one successful call to `CoInitializeEx` with `CoUninitialize`.
///
/// COM initialization is thread-affine, so this guard must be dropped on the same thread on which
/// it was created. It is held inside the reference-counted, non-`Send` platform state to preserve
/// that invariant.
#[derive(Debug)]
struct ComApartment {
    /// Identifier of the owning platform, retained for lifecycle logging.
    platform_id: usize,
}

impl ComApartment {
    fn initialize(platform_id: usize) -> windows_core::Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
        Ok(Self { platform_id })
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        log::debug!(
            "Unregistering WindowsPlatform {}: calling CoUninitialize",
            self.platform_id
        );
        unsafe { CoUninitialize() };
    }
}

struct SubclassData<T: AccessWindow, U: AccessNodeContext> {
    platform: Rc<WindowsPlatformState>,
    access_tree: WeakAccessTree<T, U>,
    root: AccessKey,
}

unsafe extern "system" fn subclass_proc<T, U>(
    window_handle: WindowHandle,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    let data_ptr = data as *mut SubclassData<T, U>;
    let data = unsafe { &*data_ptr };

    if msg == WM_GETOBJECT {
        if lparam.0 == UiaRootObjectId as isize {
            let Some(access_tree) = data.access_tree.upgrade() else {
                log::warn!(
                    "The accessibility tree for window {:?} is no longer available",
                    window_handle
                );
                return unsafe { DefSubclassProc(window_handle, msg, wparam, lparam) };
            };
            if !access_tree.contains_node(data.root) {
                log::warn!(
                    "The accessibility root for window {:?} is no longer available",
                    window_handle
                );
                return unsafe { DefSubclassProc(window_handle, msg, wparam, lparam) };
            }
            let provider: IRawElementProviderSimple = WindowsProvider {
                platform: data.platform.clone(),
                access_tree: access_tree.downgrade(),
                node: data.root,
                text_range: None,
            }
            .into();
            return unsafe {
                UiaReturnRawElementProvider(window_handle, wparam, lparam, &provider)
            };
        }
    }

    let result = unsafe { DefSubclassProc(window_handle, msg, wparam, lparam) };

    if msg == WM_NCDESTROY {
        let _ = unsafe { RemoveWindowSubclass(window_handle, Some(subclass_proc::<T, U>), id) };
        unsafe {
            drop(Box::from_raw(data_ptr));
        }
    }

    result
}

pub struct WindowsPlatform {
    state: Rc<WindowsPlatformState>,
}

impl WindowsPlatform {
    pub fn new() -> Self {
        Self {
            state: Rc::new(WindowsPlatformState {
                id: NEXT_PLATFORM_ID.fetch_add(1, Ordering::Relaxed),
                com_apartment: OnceCell::new(),
                focus_request: Cell::new(None),
            }),
        }
    }
}

impl Default for WindowsPlatform {
    fn default() -> Self {
        Self::new()
    }
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    IToggleProvider,
    IRangeValueProvider,
    IValueProvider,
    ITextProvider,
    ITextRangeProvider,
    IGridProvider,
    IGridItemProvider,
    ITableProvider,
    ITableItemProvider,
    ISelectionProvider,
    ISelectionItemProvider,
    IInvokeProvider,
    IScrollProvider,
    IScrollItemProvider,
    IExpandCollapseProvider
)]
struct WindowsProvider<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    platform: Rc<WindowsPlatformState>,
    access_tree: WeakAccessTree<T, U>,
    node: AccessKey,
    text_range: Option<Range<u64>>,
}

impl<T: AccessWindow, U: AccessNodeContext> WindowsProvider<T, U> {
    fn access_tree(&self) -> windows_core::Result<AccessTree<T, U>> {
        self.access_tree
            .upgrade()
            .filter(|tree| tree.navigation_target(self.node) == Some(self.node))
            .ok_or_else(element_not_available)
    }

    fn provider_for(&self, node: AccessKey) -> IRawElementProviderSimple {
        WindowsProvider {
            platform: self.platform.clone(),
            access_tree: self.access_tree.clone(),
            node,
            text_range: None,
        }
        .into()
    }

    fn enabled_action_target(&self) -> windows_core::Result<AccessTree<T, U>> {
        let tree = self.access_tree()?;
        if !tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?
            .enabled()
        {
            return Err(windows_core::Error::from_hresult(windows_core::HRESULT(
                UIA_E_ELEMENTNOTENABLED as i32,
            )));
        }
        Ok(tree)
    }

    // Clients may retain the pattern while the control's range changes.
    fn range_value(&self) -> windows_core::Result<RangeValue> {
        let tree = self.access_tree()?;
        tree.get_node(self.node)
            .ok_or_else(element_not_available)?
            .range_value()
            .ok_or_else(pattern_not_supported)
    }

    fn with_read_only_value<R>(&self, read: impl FnOnce(&str) -> R) -> windows_core::Result<R> {
        let tree = self.access_tree()?;
        let node = tree.get_node(self.node).ok_or_else(element_not_available)?;
        read_only_value(&node)
            .map(read)
            .ok_or_else(pattern_not_supported)
    }

    fn provider_array(&self, nodes: &[AccessKey]) -> windows_core::Result<*mut SAFEARRAY> {
        let count = i32::try_from(nodes.len())
            .map_err(|_| windows_core::Error::from_hresult(E_OUTOFMEMORY))?;
        let array = unsafe { SafeArrayCreateVector(VT_UNKNOWN, 0, count as u32) };
        if array.is_null() {
            return Err(windows_core::Error::from_hresult(E_OUTOFMEMORY));
        }

        for (index, &key) in nodes.iter().enumerate() {
            let provider = self.provider_for(key);
            // SAFETY: The index is in bounds. VT_UNKNOWN takes the interface
            // pointer directly and AddRefs it for the lifetime of the array.
            if let Err(error) =
                unsafe { SafeArrayPutElement(array, &(index as i32), provider.as_raw()) }
            {
                let _ = unsafe { SafeArrayDestroy(array) };
                return Err(error);
            }
        }
        Ok(array)
    }

    fn dispatch_selection_action(&self, event: AccessEvent) -> windows_core::Result<()> {
        let access_tree = self.enabled_action_target()?;
        let selection_group = find_selection_group(&access_tree, self.node)?;
        let previous_selection = selected_items_in_group(&access_tree, selection_group)?;

        access_tree
            .dispatch_access_event(self.node, event)
            .map_err(|_| element_not_available())?;

        // Selecting an option can synchronously dismiss the entire popup.
        if access_tree.is_hidden(selection_group) {
            return Ok(());
        }
        let current_selection = selected_items_in_group(&access_tree, selection_group)?;
        raise_selection_item_events(&previous_selection, &current_selection, |node, event_id| {
            if !access_tree.contains_node(node) {
                return Err(element_not_available());
            }
            let provider = self.provider_for(node);
            unsafe { UiaRaiseAutomationEvent(&provider, event_id) }
        })
    }
}

impl<T: AccessWindow, U: AccessNodeContext> AccessPlatform<T, U> for WindowsPlatform {
    fn register_platform(&self) -> Result<(), ()> {
        if self.state.com_apartment.get().is_some() {
            return Ok(());
        }

        let result = ComApartment::initialize(self.state.id);
        log::debug!(
            "Registered WindowsPlatform {}: CoInitializeEx result: {:?}",
            self.state.id,
            result
        );
        let apartment = result.map_err(|_| ())?;
        self.state.com_apartment.set(apartment).map_err(|_| ())
    }

    fn register_window(&self, window: T, access_tree: &AccessTree<T, U>) -> Result<(), ()> {
        let window_handle = get_window_handle(&window).map_err(|_| ())?;
        let root = access_tree.get_window_root(&window).ok_or(())?;
        log::debug!(
            "Registering window handle {:?} with WindowsPlatform {}",
            window_handle,
            self.state.id
        );

        let data = Box::new(SubclassData {
            platform: self.state.clone(),
            access_tree: access_tree.downgrade(),
            root,
        });
        let data = Box::into_raw(data);
        let id = data as usize;

        let result = unsafe {
            SetWindowSubclass(
                window_handle,
                Some(subclass_proc::<T, U>),
                id,
                data as usize,
            )
        }
        .ok()
        .map_err(|_| ());

        if result.is_err() {
            unsafe {
                drop(Box::from_raw(data));
            }
        }

        result
    }

    fn wants_name_changes(&self) -> bool {
        unsafe { UiaClientsAreListening() }.as_bool()
    }

    fn children_changed(&self, node: AccessKey, access_tree: &AccessTree<T, U>) -> Result<(), ()> {
        if !unsafe { UiaClientsAreListening() }.as_bool() {
            return Ok(());
        }
        let Some(node) = access_tree.navigation_target(node) else {
            return Ok(());
        };
        if access_tree
            .get_node_root(node)
            .and_then(|root| access_tree.get_root_window(root))
            .is_none()
        {
            return Ok(());
        }
        let provider: IRawElementProviderSimple = WindowsProvider {
            platform: self.state.clone(),
            access_tree: access_tree.downgrade(),
            node,
            text_range: None,
        }
        .into();
        unsafe {
            UiaRaiseStructureChangedEvent(
                &provider,
                StructureChangeType_ChildrenInvalidated,
                ptr::null_mut(),
                0,
            )
        }
        .map_err(|_| ())
    }

    fn focus_changed(&self, node: AccessKey, access_tree: &AccessTree<T, U>) -> Result<(), ()> {
        let Some(node) = access_tree.navigation_target(node) else {
            return Ok(());
        };
        let provider: IRawElementProviderSimple = WindowsProvider {
            platform: self.state.clone(),
            access_tree: access_tree.downgrade(),
            node,
            text_range: None,
        }
        .into();

        unsafe { UiaRaiseAutomationEvent(&provider, UIA_AutomationFocusChangedEventId) }
            .map_err(|_| ())
    }

    fn property_changed(
        &self,
        node: AccessKey,
        property: AccessProperty,
        old_value: AccessPropertyValue<'_>,
        new_value: AccessPropertyValue<'_>,
        access_tree: &AccessTree<T, U>,
    ) -> Result<(), ()> {
        if access_tree.navigation_target(node) != Some(node) {
            return Ok(());
        }
        let property_id = uia_property_id(property);
        let old_value = uia_property_variant(property, old_value).ok_or(())?;
        let new_value = uia_property_variant(property, new_value).ok_or(())?;

        let provider: IRawElementProviderSimple = WindowsProvider {
            platform: self.state.clone(),
            access_tree: access_tree.downgrade(),
            node,
            text_range: None,
        }
        .into();

        let property_result = unsafe {
            UiaRaiseAutomationPropertyChangedEvent(&provider, property_id, &old_value, &new_value)
        };
        let live_region_result = if property == AccessProperty::Name
            && access_tree
                .get_node(node)
                .is_some_and(|node| node.live_setting() != LiveSetting::Off)
        {
            unsafe { UiaRaiseAutomationEvent(&provider, UIA_LiveRegionChangedEventId) }
        } else {
            Ok(())
        };

        property_result.and(live_region_result).map_err(|_| ())
    }
}

// Defines methods and properties that expose simple UI elements.
impl<T, U> IRawElementProviderSimple_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Specifies the type of Microsoft UI Automation provider; for example, whether it is a client-side (proxy) or server-side provider.
    #[allow(non_snake_case)]
    fn ProviderOptions(&self) -> windows_core::Result<ProviderOptions> {
        // The method must return either ProviderOptions_ServerSideProvider or ProviderOptions_ClientSideProvider.
        //
        // UI Automation handles the various types of providers differently.
        // For example, events from a server-side provider are broadcast to all listening clients,
        // but events from client-side (proxy) providers remain in the client.
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    /// Retrieves a pointer to an object that provides support for a control pattern on a Microsoft UI Automation element.
    #[allow(non_snake_case)]
    fn GetPatternProvider(&self, pattern_id: UIA_PATTERN_ID) -> windows_core::Result<IUnknown> {
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;

        if pattern_id == UIA_ScrollPatternId {
            return match node.scroll_data() {
                ScrollData::ScrollContainer(_scroll_container) => {
                    let provider: IScrollProvider = self.to_interface();
                    return provider.cast();
                }
                _ => Err(windows_core::Error::empty()),
            };
        }

        if pattern_id == UIA_ScrollItemPatternId {
            let provider: IScrollItemProvider = self.to_interface();
            return provider.cast();
        }

        if pattern_id == UIA_TogglePatternId && node.role() == Role::CheckBox {
            let provider: IToggleProvider = self.to_interface();
            return provider.cast();
        }

        // https://learn.microsoft.com/windows/win32/winauto/uiauto-supportslidercontroltype
        if pattern_id == UIA_RangeValuePatternId && node.range_value().is_some() {
            return self.to_interface::<IRangeValueProvider>().cast();
        }
        if pattern_id == UIA_ValuePatternId && read_only_value(&node).is_some() {
            return self.to_interface::<IValueProvider>().cast();
        }

        // https://www.w3.org/TR/core-aam-1.2/#role-map-option
        if pattern_id == UIA_InvokePatternId
            && matches!(
                node.role(),
                Role::Button | Role::Link | Role::Option | Role::GridCell
            )
        {
            let provider: IInvokeProvider = self.to_interface();
            return provider.cast();
        }

        if pattern_id == UIA_TextPatternId && node.role() == Role::Label {
            let provider: ITextProvider = self.to_interface();
            return provider.cast();
        }

        // https://learn.microsoft.com/windows/win32/winauto/uiauto-supportcalendarcontroltype
        if node.role() == Role::Calendar {
            if pattern_id == UIA_GridPatternId {
                return self.to_interface::<IGridProvider>().cast();
            }
            if pattern_id == UIA_TablePatternId {
                return self.to_interface::<ITableProvider>().cast();
            }
        }
        if node.role() == Role::GridCell && calendar_for(&access_tree, self.node).is_some() {
            if pattern_id == UIA_GridItemPatternId {
                return self.to_interface::<IGridItemProvider>().cast();
            }
            if pattern_id == UIA_TableItemPatternId {
                return self.to_interface::<ITableItemProvider>().cast();
            }
        }

        if pattern_id == UIA_SelectionPatternId
            && matches!(
                node.selection_data(),
                Some(SelectionData::SelectionGroup(_))
            )
        {
            let provider: ISelectionProvider = self.to_interface();
            return provider.cast();
        }

        if pattern_id == UIA_SelectionItemPatternId
            && matches!(
                node.selection_data(),
                Some(SelectionData::SelectionGroupItem(_))
            )
        {
            let provider: ISelectionItemProvider = self.to_interface();
            return provider.cast();
        }

        // Tree items expose this pattern even for leaves. Other controls
        // opt in via their expanded state, including disclosures and combos.
        // https://learn.microsoft.com/windows/win32/winauto/uiauto-supporttreeitemcontroltype
        if pattern_id == UIA_ExpandCollapsePatternId
            && (node.role() == Role::TreeItem
                || node.expanded() != NodeExpandCollapseState::LeafNode)
        {
            let provider: IExpandCollapseProvider = self.to_interface();
            return provider.cast();
        }

        Err(windows_core::Error::empty())
    }

    /// Retrieves the value of a property supported by the Microsoft UI Automation provider.
    #[allow(non_snake_case)]
    fn GetPropertyValue(&self, property_id: UIA_PROPERTY_ID) -> windows_core::Result<VARIANT> {
        let access_tree = self.access_tree()?;
        if property_id == UIA_FrameworkIdPropertyId {
            return Ok(string_variant(&access_tree.framework_name()));
        }

        let Some(node) = access_tree.get_node(self.node) else {
            return Err(windows_core::Error::from_hresult(windows_core::HRESULT(
                UIA_E_ELEMENTNOTAVAILABLE as i32,
            )));
        };
        let role = node.role();

        if property_id == UIA_NamePropertyId {
            drop(node);
            let name = access_tree
                .accessible_name(self.node)
                .ok_or_else(element_not_available)?;
            return Ok(string_variant(&name));
        }
        // https://www.w3.org/TR/core-aam-1.2/#aria-description
        if property_id == UIA_FullDescriptionPropertyId && !node.description().is_empty() {
            return Ok(string_variant(node.description()));
        }
        if property_id == UIA_ValueValuePropertyId {
            return Ok(string_variant(node.value()));
        }
        if property_id == UIA_IsValuePatternAvailablePropertyId {
            return Ok(bool_variant(read_only_value(&node).is_some()));
        }
        if property_id == UIA_ValueIsReadOnlyPropertyId && read_only_value(&node).is_some() {
            return Ok(bool_variant(true));
        }
        if property_id == UIA_IsRangeValuePatternAvailablePropertyId {
            return Ok(bool_variant(node.range_value().is_some()));
        }
        if let Some(range) = node.range_value() {
            if property_id == UIA_RangeValueValuePropertyId {
                return Ok(range.value.into());
            }
            if property_id == UIA_RangeValueMinimumPropertyId {
                return Ok(range.minimum.into());
            }
            if property_id == UIA_RangeValueMaximumPropertyId {
                return Ok(range.maximum.into());
            }
            if property_id == UIA_RangeValueSmallChangePropertyId {
                return Ok(range.small_change.into());
            }
            if property_id == UIA_RangeValueLargeChangePropertyId {
                return Ok(range.large_change.into());
            }
            if property_id == UIA_RangeValueIsReadOnlyPropertyId {
                return Ok(bool_variant(range.read_only));
            }
        }
        // Core-AAM exposes a region as a landmark only while it has a name.
        // https://www.w3.org/TR/core-aam-1.2/#role-map-region
        let role_property = property_id == UIA_LocalizedControlTypePropertyId
            || property_id == UIA_AriaRolePropertyId;
        if role_property
            || property_id == UIA_LandmarkTypePropertyId
            || property_id == UIA_LocalizedLandmarkTypePropertyId
        {
            let landmark = match role {
                Role::Navigation => Some((UIA_NavigationLandmarkTypeId, "navigation")),
                Role::Main => Some((UIA_MainLandmarkTypeId, "main")),
                Role::Region
                    if access_tree
                        .accessible_name(self.node)
                        .is_some_and(|s| !s.is_empty()) =>
                {
                    Some((UIA_CustomLandmarkTypeId, "region"))
                }
                _ => None,
            };
            if let Some((id, name)) = landmark {
                return Ok(if property_id == UIA_LandmarkTypePropertyId {
                    i32_variant(id.0)
                } else {
                    string_variant(name)
                });
            }
        }
        if role_property {
            match role {
                Role::Heading => return Ok(string_variant("heading")),
                Role::Status => return Ok(string_variant("status")),
                Role::Row => return Ok(string_variant("row")),
                Role::GridCell if property_id == UIA_LocalizedControlTypePropertyId => {
                    return Ok(string_variant("item"));
                }
                Role::GridCell => return Ok(string_variant("gridcell")),
                Role::RadioGroup if property_id == UIA_AriaRolePropertyId => {
                    return Ok(string_variant("radiogroup"));
                }
                Role::TextArea if property_id == UIA_AriaRolePropertyId => {
                    return Ok(string_variant("textbox"));
                }
                _ => {}
            }
        }
        if property_id == UIA_AriaPropertiesPropertyId && role == Role::TextArea {
            return Ok(string_variant("multiline=true"));
        }
        if role == Role::Heading {
            // https://www.w3.org/TR/core-aam-1.2/#role-map-heading
            // https://www.w3.org/TR/core-aam-1.2/#aria-level-on-heading
            if property_id == UIA_HeadingLevelPropertyId {
                return Ok(i32_variant(
                    HeadingLevel1.0 + i32::from(node.heading_level()) - 1,
                ));
            }
            if property_id == UIA_AriaPropertiesPropertyId {
                return Ok(string_variant(&alloc::format!(
                    "level={}",
                    node.heading_level()
                )));
            }
        }
        if property_id == UIA_ExpandCollapseExpandCollapseStatePropertyId
            && (role == Role::TreeItem || node.expanded() != NodeExpandCollapseState::LeafNode)
        {
            return Ok(i32_variant(uia_expansion(node.expanded()).0));
        }
        if property_id == UIA_ToggleToggleStatePropertyId && role == Role::CheckBox {
            return Ok(i32_variant(uia_toggle_state(node.checked()).0));
        }
        if property_id == UIA_SelectionItemIsSelectedPropertyId
            && let Some(SelectionData::SelectionGroupItem(selection_group_item)) =
                node.selection_data()
        {
            return Ok(bool_variant(selection_group_item.is_selected));
        }
        if property_id == UIA_LiveSettingPropertyId {
            return Ok(i32_variant(uia_live_setting(node.live_setting())));
        }
        if property_id == UIA_NativeWindowHandlePropertyId
            && access_tree.get_parent(self.node).is_none()
        {
            let Some(window) = access_tree.get_root_window(self.node) else {
                return Err(windows_core::Error::from_hresult(windows_core::HRESULT(
                    UIA_E_ELEMENTNOTAVAILABLE as i32,
                )));
            };
            return Ok(i32_variant(get_window_handle(&window)?.0 as isize as i32));
        }
        if property_id == UIA_ControlTypePropertyId {
            return Ok(i32_variant(control_type(role)));
        }
        if property_id == UIA_IsControlElementPropertyId {
            return Ok(bool_variant(true));
        }
        if property_id == UIA_IsContentElementPropertyId {
            return Ok(bool_variant(is_content_element(role)));
        }
        if property_id == UIA_IsEnabledPropertyId {
            return Ok(bool_variant(node.enabled()));
        }
        if property_id == UIA_IsKeyboardFocusablePropertyId {
            return Ok(bool_variant(node.is_keyboard_focusable()));
        }
        if property_id == UIA_IsOffscreenPropertyId && role == Role::Option {
            let bounds = node.bounding_rect();
            let collapsed = access_tree
                .get_parent(self.node)
                .is_some_and(|parent| access_tree.has_presentational_children(parent));
            return Ok(bool_variant(
                collapsed || bounds.width <= 0.0 || bounds.height <= 0.0,
            ));
        }
        if property_id == UIA_HasKeyboardFocusPropertyId {
            let root = access_tree
                .get_node_root(self.node)
                .ok_or_else(element_not_available)?;
            return Ok(bool_variant(
                uia_focus(&access_tree, root) == Some(self.node),
            ));
        }

        Ok(VARIANT::default())
    }

    /// Specifies the host provider for this element.
    #[allow(non_snake_case)]
    fn HostRawElementProvider(&self) -> windows_core::Result<IRawElementProviderSimple> {
        // This property is generally the Microsoft UI Automation provider for the window of a custom control.
        // UI Automation uses this provider in combination with the custom provider.
        // For example, the runtime identifier of the element is usually obtained from the host provider.
        //
        // A host provider must be returned in the following cases: when the element is a fragment root,
        // when the element is a simple element (such as a push button), and when the provider is a repositioning
        // placeholder (for more information, see Provider Repositioning). In other cases, the property should be NULL.
        let access_tree = self.access_tree()?;
        if access_tree.get_parent(self.node).is_some() {
            return Err(windows_core::Error::empty());
        }

        let Some(window) = access_tree.get_root_window(self.node) else {
            return Err(windows_core::Error::from_hresult(windows_core::HRESULT(
                UIA_E_ELEMENTNOTAVAILABLE as i32,
            )));
        };

        unsafe { UiaHostProviderFromHwnd(get_window_handle(&window)?) }
    }
}

// Writes use the RangeValue or SelectionItem pattern.
#[allow(non_snake_case)]
impl<T: AccessWindow, U: AccessNodeContext> IValueProvider_Impl for WindowsProvider_Impl<T, U> {
    fn SetValue(&self, _value: &windows_core::PCWSTR) -> windows_core::Result<()> {
        self.enabled_action_target()?;
        self.with_read_only_value(|_| ())?;
        Err(windows_core::Error::from_hresult(windows_core::HRESULT(
            UIA_E_INVALIDOPERATION as i32,
        )))
    }

    fn Value(&self) -> windows_core::Result<BSTR> {
        self.with_read_only_value(|text| BSTR::from(text))
    }

    fn IsReadOnly(&self) -> windows_core::Result<BOOL> {
        self.with_read_only_value(|_| TRUE)
    }
}

// Keep values in the control's own units. UIA clients can calculate percentages
// from Value, Minimum and Maximum, including when the range does not start at 0.
// https://learn.microsoft.com/windows/win32/winauto/uiauto-implementingrangevalue
#[allow(non_snake_case)]
impl<T: AccessWindow, U: AccessNodeContext> IRangeValueProvider_Impl
    for WindowsProvider_Impl<T, U>
{
    fn SetValue(&self, value: f64) -> windows_core::Result<()> {
        let tree = self.enabled_action_target()?;
        let range = self.range_value()?;
        if range.read_only {
            return Err(windows_core::Error::from_hresult(windows_core::HRESULT(
                UIA_E_INVALIDOPERATION as i32,
            )));
        }
        if !value.is_finite() || !(range.minimum..=range.maximum).contains(&value) {
            return Err(windows_core::Error::from_hresult(E_INVALIDARG));
        }
        // Let the control apply its step policy, publish the actual resulting
        // value, and notify listeners through the regular input path.
        tree.dispatch_access_event(self.node, AccessEvent::SetRangeValue(value))
            .map_err(|_| element_not_available())
    }

    fn Value(&self) -> windows_core::Result<f64> {
        Ok(self.range_value()?.value)
    }

    fn IsReadOnly(&self) -> windows_core::Result<BOOL> {
        Ok(self.range_value()?.read_only.into())
    }

    fn Minimum(&self) -> windows_core::Result<f64> {
        Ok(self.range_value()?.minimum)
    }

    fn Maximum(&self) -> windows_core::Result<f64> {
        Ok(self.range_value()?.maximum)
    }

    fn SmallChange(&self) -> windows_core::Result<f64> {
        Ok(self.range_value()?.small_change)
    }

    fn LargeChange(&self) -> windows_core::Result<f64> {
        Ok(self.range_value()?.large_change)
    }
}

// Provides access to controls that can cycle through a set of states and maintain a state after it is set.
#[allow(non_snake_case)]
impl<T, U> IToggleProvider_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Cycles through the toggle states of a control.
    #[allow(non_snake_case)]
    fn Toggle(&self) -> windows_core::Result<()> {
        let access_tree = self.access_tree()?;
        access_tree
            .dispatch_access_event(self.node, AccessEvent::Toggle)
            .map_err(|_| element_not_available())
    }

    /// Specifies the toggle state of the control.
    #[allow(non_snake_case)]
    fn ToggleState(&self) -> windows_core::Result<ToggleState> {
        // A control must cycle through its ToggleState in this order:
        // ToggleState_On, ToggleState_Off and, if supported, ToggleState_Indeterminate.
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        if node.role() != Role::CheckBox {
            return Err(windows_core::Error::empty());
        }

        Ok(uia_toggle_state(node.checked()))
    }
}

// Exposes methods and properties on UI elements that are part of a structure more than one level deep,
// such as a list box or list item. Implemented by Microsoft UI Automation provider.
impl<T, U> IRawElementProviderFragment_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Retrieves the Microsoft UI Automation element in a specified direction within the UI Automation tree.
    #[allow(non_snake_case, non_upper_case_globals)]
    fn Navigate(
        &self,
        direction: NavigateDirection,
    ) -> windows_core::Result<IRawElementProviderFragment> {
        /*
        The UI Automation server's implementations of this method define the structure of the UI
        Automation tree.
        Navigation must be supported upward to the parent, downward to the first and last child,
        and laterally to the next and previous siblings, as applicable.
        Each child node has only one parent and must be placed in the chain of siblings reached
        from the parent by NavigateDirection_FirstChild and NavigateDirection_LastChild.
        Relationships among siblings must be identical in both directions: if A is B's previous
        sibling (NavigateDirection_PreviousSibling), then B is A's next sibling
        (NavigateDirection_NextSibling). A first child (NavigateDirection_FirstChild) has no
        previous sibling, and a last child (NavigateDirection_LastChild) has no next sibling.
        Fragment roots do not enable navigation to a parent or siblings; navigation among
        fragment roots is handled by the default window providers. Elements in fragments must
        navigate only to other elements within that fragment.
         */
        let access_tree = self.access_tree()?;
        if matches!(
            direction,
            NavigateDirection_FirstChild | NavigateDirection_LastChild
        ) && access_tree.has_presentational_children(self.node)
        {
            return Err(windows_core::Error::empty());
        }
        let node = match direction {
            NavigateDirection_FirstChild => access_tree.get_first_child(self.node),
            NavigateDirection_LastChild => access_tree.get_last_child(self.node),
            NavigateDirection_NextSibling => access_tree.get_next_sibling(self.node),
            NavigateDirection_Parent => access_tree.get_parent(self.node),
            NavigateDirection_PreviousSibling => access_tree.get_previous_sibling(self.node),
            _ => unreachable!(),
        };

        let Some(node) = core::iter::successors(node, |node| match direction {
            NavigateDirection_FirstChild | NavigateDirection_NextSibling => {
                access_tree.get_next_sibling(*node)
            }
            NavigateDirection_LastChild | NavigateDirection_PreviousSibling => {
                access_tree.get_previous_sibling(*node)
            }
            _ => None,
        })
        .find_map(|node| access_tree.navigation_target(node))
        .filter(|&node| node != self.node) else {
            return Err(windows_core::Error::empty());
        };

        Ok(WindowsProvider {
            platform: self.platform.clone(),
            access_tree: self.access_tree.clone(),
            node,
            text_range: None,
        }
        .into())
    }

    /// Retrieves the runtime identifier of an element.
    #[allow(non_snake_case)]
    fn GetRuntimeId(&self) -> windows_core::Result<*mut SAFEARRAY> {
        let access_tree = self.access_tree()?;
        let Some(node) = access_tree.get_node(self.node) else {
            return Err(element_not_available());
        };

        // Implementations should return NULL for a top-level element that is hosted in a window.
        if access_tree.get_parent(self.node).is_none() {
            return Ok(ptr::null_mut());
        }

        // Other elements should return an array that contains UiaAppendRuntimeId,
        // followed by a value that is unique within an instance of the fragment.
        let id = node.id();

        let runtime_id = [
            UiaAppendRuntimeId as i32,
            id as u32 as i32,
            (id >> 32) as u32 as i32,
        ];

        // SAFETY: The array has exactly `runtime_id.len()` VT_I4 elements, and each
        // call supplies an in-bounds index and a valid pointer to an i32 value.
        let array = unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, runtime_id.len() as u32);
            if array.is_null() {
                return Err(windows_core::Error::from_hresult(E_OUTOFMEMORY));
            }

            for (index, value) in runtime_id.iter().enumerate() {
                let index = index as i32;
                if let Err(error) = SafeArrayPutElement(array, &index, ptr::from_ref(value).cast())
                {
                    let _ = SafeArrayDestroy(array);
                    return Err(error);
                }
            }

            array
        };

        Ok(array)
    }

    /// Specifies the bounding rectangle of this element.
    #[allow(non_snake_case)]
    fn BoundingRectangle(&self) -> windows_core::Result<UiaRect> {
        // The bounding rectangle is defined by the location of the top left corner on the screen, and the dimensions.
        // No clipping is required if the element is partly obscured or partly off-screen.
        // The IsOffscreen property should be set to indicate whether the rectangle is actually visible.
        // Not all points within the bounding rectangle are necessarily clickable.
        let access_tree = self.access_tree()?;
        let Some(node) = access_tree.get_node(self.node) else {
            return Err(element_not_available());
        };
        let rect = node.bounding_rect();
        let Some(root) = access_tree.get_node_root(self.node) else {
            return Err(element_not_available());
        };
        let window_handle = root_window_handle(&access_tree, root)?;

        if self.node == root && node.role() == Role::Window {
            return window_bounding_rect(window_handle);
        }

        let origin = client_origin(window_handle)?;

        Ok(screen_rect(rect, origin))
    }

    /// Retrieves an array of root fragments that are embedded in the Microsoft UI Automation tree rooted at the current element.
    #[allow(non_snake_case)]
    fn GetEmbeddedFragmentRoots(&self) -> windows_core::Result<*mut SAFEARRAY> {
        // This method returns an array of fragments only if the current element is hosting another automation framework.
        // Most providers return NULL.
        Ok(ptr::null_mut())
    }

    /// Sets the focus to this element.
    #[allow(non_snake_case)]
    fn SetFocus(&self) -> windows_core::Result<()> {
        // The Microsoft UI Automation framework will ensure that the part of the interface that hosts
        // this fragment is already focused before calling this method. Your implementation should
        // update only its internal focus state; for example, by repainting a list item to show
        // that it has the focus. If you prefer that UI Automation not focus the parent window,
        // set ProviderOptions_ProviderOwnsSetFocus in IRawElementProviderSimple::ProviderOptions
        // for the fragment root.
        let tree = self.enabled_action_target()?;
        let root = tree
            .get_node_root(self.node)
            .ok_or_else(element_not_available)?;
        let node = tree.get_node(self.node).ok_or_else(element_not_available)?;
        let id = node.id();
        let request_keyboard_focus = node.role() != Role::Window && node.is_keyboard_focusable();
        drop(node);
        if self.platform.focus_request.get() == Some(id) {
            return Ok(());
        }

        let previous = tree.get_focus(root);
        if request_keyboard_focus {
            // Issho tracks accessibility focus. The toolkit must also route
            // keyboard input to the widget that received this request.
            let outer = self.platform.focus_request.replace(Some(id));
            let result = tree.dispatch_access_event(self.node, AccessEvent::Focus);
            self.platform.focus_request.set(outer);
            result.map_err(|_| element_not_available())?;

            // A synchronous handler can remove, hide, move or disable the
            // target, or redirect focus to a different widget.
            self.enabled_action_target()?;
            if tree.get_node_root(self.node) != Some(root) {
                return Err(element_not_available());
            }
        }
        if tree.get_focus(root) == previous {
            // Preserve retained focus for clients without a focus handler.
            tree.set_focus(root, Some(self.node));
        }
        Ok(())
    }

    /// Specifies the root node of the fragment.
    #[allow(non_snake_case)]
    fn FragmentRoot(&self) -> windows_core::Result<IRawElementProviderFragmentRoot> {
        // A provider for a fragment root should return a pointer to its own implementation of IRawElementProviderFragmentRoot.
        let access_tree = self.access_tree()?;
        let Some(root) = access_tree.get_node_root(self.node) else {
            return Err(windows_core::Error::from_hresult(windows_core::HRESULT(
                UIA_E_ELEMENTNOTAVAILABLE as i32,
            )));
        };

        if root == self.node {
            return Ok(self.to_interface());
        }

        Ok(WindowsProvider {
            platform: self.platform.clone(),
            access_tree: self.access_tree.clone(),
            node: root,
            text_range: None,
        }
        .into())
    }
}

// Exposes methods and properties on the root element in a fragment.
impl<T, U> IRawElementProviderFragmentRoot_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Retrieves the provider of the element that is at the specified point in this fragment.
    #[allow(non_snake_case)]
    fn ElementProviderFromPoint(
        &self,
        x: f64,
        y: f64,
    ) -> windows_core::Result<IRawElementProviderFragment> {
        // The returned provider should correspond to the element that would receive mouse input at
        // the specified point.
        // If the point is on this element but not on any child element, either NULL or the provider
        // of the fragment root is returned. If the point is on an element in another
        // framework that is hosted by this fragment, the method returns the element
        // that hosts that fragment (as indicated by IRawElementProviderFragment::GetEmbeddedFragmentRoots).
        let access_tree = self.access_tree()?;
        let Some(root) = access_tree.get_node_root(self.node) else {
            return Err(element_not_available());
        };
        let origin = client_origin(root_window_handle(&access_tree, root)?)?;
        let (x, y) = window_point(x, y, origin);
        let Some(node) = access_tree
            .element_from_point(root, x, y)
            .and_then(|hit| access_tree.navigation_target(hit))
        else {
            return Err(windows_core::Error::empty());
        };

        Ok(WindowsProvider {
            platform: self.platform.clone(),
            access_tree: self.access_tree.clone(),
            node,
            text_range: None,
        }
        .into())
    }

    /// Retrieves the element in this fragment that has the input focus.
    #[allow(non_snake_case)]
    fn GetFocus(&self) -> windows_core::Result<IRawElementProviderFragment> {
        let access_tree = self.access_tree()?;
        let Some(root) = access_tree.get_node_root(self.node) else {
            return Err(windows_core::Error::from_hresult(windows_core::HRESULT(
                UIA_E_ELEMENTNOTAVAILABLE as i32,
            )));
        };
        let Some(focus) = uia_focus(&access_tree, root) else {
            return Err(windows_core::Error::empty());
        };

        Ok(WindowsProvider {
            platform: self.platform.clone(),
            access_tree: self.access_tree.clone(),
            node: focus,
            text_range: None,
        }
        .into())
    }
}

// Provides access to controls that contain text.
impl<T, U> ITextProvider_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Returns the degenerate (empty) text range nearest to the specified screen coordinates.
    #[allow(non_snake_case)]
    fn GetSelection(&self) -> windows_core::Result<*mut SAFEARRAY> {
        Ok(ptr::null_mut())
    }

    /// Retrieves an array of disjoint text ranges from a text-based control where each text
    /// range represents a contiguous span of visible text.
    #[allow(non_snake_case)]
    fn GetVisibleRanges(&self) -> windows_core::Result<*mut SAFEARRAY> {
        Ok(ptr::null_mut())
    }

    /// Retrieves a text range enclosing a child element such as an image, hyperlink, or other embedded object.
    #[allow(non_snake_case)]
    fn RangeFromChild(
        &self,
        child_element: Ref<IRawElementProviderSimple>,
    ) -> windows_core::Result<ITextRangeProvider> {
        Ok(WindowsProvider {
            platform: self.platform.clone(),
            access_tree: self.access_tree.clone(),
            node: self.node,
            text_range: None,
        }
        .into())
    }

    /// Retrieves a collection of text ranges that represents the currently selected text in a text-based control.
    #[allow(non_snake_case)]
    fn RangeFromPoint(&self, point: &UiaPoint) -> windows_core::Result<ITextRangeProvider> {
        Ok(WindowsProvider {
            platform: self.platform.clone(),
            access_tree: self.access_tree.clone(),
            node: self.node,
            text_range: None,
        }
        .into())
    }

    /// Retrieves a text range that encloses the main text of a document.
    #[allow(non_snake_case)]
    fn DocumentRange(&self) -> windows_core::Result<ITextRangeProvider> {
        Ok(WindowsProvider {
            platform: self.platform.clone(),
            access_tree: self.access_tree.clone(),
            node: self.node,
            text_range: None,
        }
        .into())
    }

    /// Retrieves a value that specifies the type of text selection that is supported by the control.
    #[allow(non_snake_case)]
    fn SupportedTextSelection(&self) -> windows_core::Result<SupportedTextSelection> {
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;

        Ok(match node.supports_text_selection() {
            crate::text::SupportedTextSelection::None => SupportedTextSelection_None,
            crate::text::SupportedTextSelection::Single => SupportedTextSelection_Single,
            crate::text::SupportedTextSelection::Multiple => SupportedTextSelection_Multiple,
        })
    }
}

// Provides access to a span of continuous text in a text container that implements ITextProvider or ITextProvider2.
impl<T, U> ITextRangeProvider_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Returns a new ITextRangeProvider identical to the original ITextRangeProvider and
    /// inheriting all properties of the original.
    #[allow(non_snake_case)]
    fn Clone(&self) -> windows_core::Result<ITextRangeProvider> {
        // The new range can be manipulated independently from the original.
        let access_tree = self.access_tree()?;
        if access_tree.get_node(self.node).is_none() {
            return Err(element_not_available());
        }
        Ok(WindowsProvider {
            platform: self.platform.clone(),
            access_tree: self.access_tree.clone(),
            node: self.node,
            text_range: None,
        }
        .into())
    }

    /// Retrieves a value that specifies whether this text range has the same endpoints as another text range.
    #[allow(non_snake_case)]
    fn Compare(&self, range: Ref<ITextRangeProvider>) -> windows_core::Result<BOOL> {
        // This method compares the endpoints of the two text ranges, not the text in the ranges.
        // The ranges are identical if they share the same endpoints.
        // If two text ranges have different endpoints, they are not identical even if the text in
        // both ranges is exactly the same.
        Ok(TRUE)
    }

    /// Returns a value that specifies whether two text ranges have identical endpoints.
    #[allow(non_snake_case)]
    fn CompareEndpoints(
        &self,
        endpoint: TextPatternRangeEndpoint,
        target_range: Ref<ITextRangeProvider>,
        target_endpoint: TextPatternRangeEndpoint,
    ) -> windows_core::Result<i32> {
        // Returns a negative value if the caller's endpoint occurs earlier in the text than the target endpoint.
        // Returns zero if the caller's endpoint is at the same location as the target endpoint.
        // Returns a positive value if the caller's endpoint occurs later in the text than the target endpoint.
        Ok(0)
    }

    /// Normalizes the text range by the specified text unit.
    ///
    /// The range is expanded if it is smaller than the specified unit, or shortened if it is longer
    /// than the specified unit.
    #[allow(non_snake_case, non_upper_case_globals)]
    fn ExpandToEnclosingUnit(&self, unit: TextUnit) -> windows_core::Result<()> {
        // Client applications such as screen readers use this method to retrieve the full word,
        // sentence, or paragraph that exists at the insertion point or caret position.
        // Despite its name, the ITextRangeProvider::ExpandToEnclosingUnit method does not necessarily
        // expand a text range. Instead, it "normalizes" a text range by moving the endpoints so that
        // the range encompasses the specified text unit. The range is expanded if it is smaller
        // than the specified unit, or shortened if it is longer than the specified unit.
        // If the range is already an exact quantity of the specified units, it remains unchanged.
        // It is critical that the ExpandToEnclosingUnit method always normalizes text ranges
        // in a consistent manner; otherwise, other aspects of text range manipulation by text unit
        // would be unpredictable. The following diagram shows how ExpandToEnclosingUnit normalizes
        // a text range by moving the endpoints of the range.
        // ExpandToEnclosingUnit defaults to the next largest text unit supported if the specified
        // text unit is not supported by the control.
        // The order, from smallest unit to largest, is as follows:
        //     Character
        //     Format
        //     Word
        //     Line
        //     Paragraph
        //     Page
        //     Document
        // ExpandToEnclosingUnit respects both visible and hidden text.
        // Range behavior when unit is TextUnit::Format
        // TextUnit::Format as a unit value positions the boundary of a text range to expand or
        // move the range based on shared text attributes (format) of the text within the range. However,
        // using the format text unit should not move or expand a text range across the boundary of
        // an embedded object, such as an image or hyperlink.
        // For more info, see UI Automation Text Units or Text and TextRange Control Patterns.
        match unit {
            TextUnit_Character => {}
            TextUnit_Document => {}
            TextUnit_Format => {}
            TextUnit_Line => {}
            TextUnit_Paragraph => {}
            TextUnit_Page => {}
            TextUnit_Word => {}
            _ => unreachable!(),
        }
        Ok(())
    }

    /// Returns a text range subset that has the specified text attribute value.
    #[allow(non_snake_case)]
    fn FindAttribute(
        &self,
        attribute_id: UIA_TEXTATTRIBUTE_ID,
        val: &VARIANT,
        backward: BOOL,
    ) -> windows_core::Result<ITextRangeProvider> {
        // The FindAttribute method retrieves matching text regardless of whether the text is hidden
        // or visible. Clients can use UIA_IsHiddenAttributeId to check text visibility.
        todo!()
    }

    #[allow(non_snake_case)]
    fn FindText(
        &self,
        text: &BSTR,
        backward: BOOL,
        ignore_case: BOOL,
    ) -> windows_core::Result<ITextRangeProvider> {
        todo!()
    }

    #[allow(non_snake_case)]
    fn GetAttributeValue(
        &self,
        _attribute_id: UIA_TEXTATTRIBUTE_ID,
    ) -> windows_core::Result<VARIANT> {
        Ok(VARIANT::default())
    }

    #[allow(non_snake_case)]
    fn GetBoundingRectangles(&self) -> windows_core::Result<*mut SAFEARRAY> {
        // The bounding rectangle is defined by the location of the top left corner on the screen, and the dimensions.
        // No clipping is required if the element is partly obscured or partly off-screen.
        // The IsOffscreen property should be set to indicate whether the rectangle is actually visible.
        // Not all points within the bounding rectangle are necessarily clickable.
        let access_tree = self.access_tree()?;
        let Some(node) = access_tree.get_node(self.node) else {
            return Err(element_not_available());
        };
        let rect = node.bounding_rect();
        let Some(root) = access_tree.get_node_root(self.node) else {
            return Err(element_not_available());
        };
        let window_handle = root_window_handle(&access_tree, root)?;

        let rect = if self.node == root && node.role() == Role::Window {
            window_bounding_rect(window_handle)?
        } else {
            let origin = client_origin(window_handle)?;
            screen_rect(rect, origin)
        };
        let coordinates = [rect.left, rect.top, rect.width, rect.height];

        // SAFETY: The array has exactly `coordinates.len()` VT_R8 elements, and each
        // call supplies an in-bounds index and a valid pointer to an f64 value.
        let array = unsafe {
            let array = SafeArrayCreateVector(VT_R8, 0, coordinates.len() as u32);
            if array.is_null() {
                return Err(windows_core::Error::from_hresult(E_OUTOFMEMORY));
            }

            for (index, value) in coordinates.iter().enumerate() {
                let index = index as i32;
                if let Err(error) = SafeArrayPutElement(array, &index, ptr::from_ref(value).cast())
                {
                    let _ = SafeArrayDestroy(array);
                    return Err(error);
                }
            }

            array
        };

        Ok(array)
    }

    #[allow(non_snake_case)]
    fn GetEnclosingElement(&self) -> windows_core::Result<IRawElementProviderSimple> {
        Err(windows_core::Error::from_hresult(E_INVALIDARG))
    }

    #[allow(non_snake_case)]
    fn GetText(&self, maxlength: i32) -> windows_core::Result<BSTR> {
        let tree = self.access_tree()?;
        let node = tree.get_node(self.node).ok_or_else(element_not_available)?;
        if node.role() != Role::Label {
            return Err(pattern_not_supported());
        }
        // The static text provider exposes the whole document. Older clients
        // supplied its text as the value or label.
        let text = if !node.text_content().is_empty() {
            node.text_content()
        } else if !node.value().is_empty() {
            node.value()
        } else {
            node.label()
        };
        if maxlength < -1 {
            return Err(windows_core::Error::from_hresult(E_INVALIDARG));
        }
        // -1 means unbounded. A BSTR length counts UTF-16 code units.
        if maxlength >= 0 {
            let mut remaining = maxlength as usize;
            for (index, character) in text.char_indices() {
                if character.len_utf16() > remaining {
                    return Ok(BSTR::from(&text[..index]));
                }
                remaining -= character.len_utf16();
            }
        }
        Ok(BSTR::from(text))
    }

    #[allow(non_snake_case)]
    fn Move(&self, unit: TextUnit, count: i32) -> windows_core::Result<i32> {
        Ok(0)
    }

    #[allow(non_snake_case)]
    fn MoveEndpointByUnit(
        &self,
        endpoint: TextPatternRangeEndpoint,
        unit: TextUnit,
        count: i32,
    ) -> windows_core::Result<i32> {
        Ok(0)
    }

    #[allow(non_snake_case)]
    fn MoveEndpointByRange(
        &self,
        endpoint: TextPatternRangeEndpoint,
        target_range: Ref<ITextRangeProvider>,
        target_end_point: TextPatternRangeEndpoint,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    /// Selects the span of text that corresponds to this text range, and removes any previous selection.
    #[allow(non_snake_case)]
    fn Select(&self) -> windows_core::Result<()> {
        // Providing a degenerate text range will move the text insertion point.
        let access_tree = self.access_tree()?;
        let event = AccessEvent::TextSelection(self.text_range.clone().unwrap());
        access_tree
            .dispatch_access_event(self.node, event)
            .map_err(|_| element_not_available())
    }

    #[allow(non_snake_case)]
    fn AddToSelection(&self) -> windows_core::Result<()> {
        Ok(())
    }

    #[allow(non_snake_case)]
    fn RemoveFromSelection(&self) -> windows_core::Result<()> {
        Ok(())
    }

    #[allow(non_snake_case)]
    fn ScrollIntoView(&self, align_to_top: BOOL) -> windows_core::Result<()> {
        Ok(())
    }

    #[allow(non_snake_case)]
    fn GetChildren(&self) -> windows_core::Result<*mut SAFEARRAY> {
        Ok(ptr::null_mut())
    }
}

impl<T: AccessWindow, U: AccessNodeContext> WindowsProvider<T, U> {
    fn calendar_grid(&self) -> windows_core::Result<CalendarGrid> {
        let tree = self.access_tree()?;
        let calendar = calendar_for(&tree, self.node).ok_or_else(element_not_available)?;
        CalendarGrid::read(&tree, calendar).ok_or_else(element_not_available)
    }

    fn cell_position(&self) -> windows_core::Result<(i32, i32, Option<AccessKey>)> {
        let grid = self.calendar_grid()?;
        let (row, col) = grid.position(self.node).ok_or_else(element_not_available)?;
        Ok((row as i32, col as i32, grid.headers.get(col).copied()))
    }
}

#[allow(non_snake_case)]
impl<T: AccessWindow, U: AccessNodeContext> IGridProvider_Impl for WindowsProvider_Impl<T, U> {
    fn GetItem(&self, row: i32, column: i32) -> windows_core::Result<IRawElementProviderSimple> {
        let grid = self.calendar_grid()?;
        let cell = grid
            .rows
            .get(row as usize)
            .and_then(|cells| cells.get(column as usize))
            .ok_or_else(|| windows_core::Error::from_hresult(E_INVALIDARG))?;
        Ok(self.provider_for(*cell))
    }

    fn RowCount(&self) -> windows_core::Result<i32> {
        Ok(self.calendar_grid()?.rows.len() as i32)
    }

    fn ColumnCount(&self) -> windows_core::Result<i32> {
        Ok(self.calendar_grid()?.column_count() as i32)
    }
}

#[allow(non_snake_case)]
impl<T: AccessWindow, U: AccessNodeContext> ITableProvider_Impl for WindowsProvider_Impl<T, U> {
    fn GetRowHeaders(&self) -> windows_core::Result<*mut SAFEARRAY> {
        self.access_tree()?;
        self.provider_array(&[])
    }

    fn GetColumnHeaders(&self) -> windows_core::Result<*mut SAFEARRAY> {
        self.provider_array(&self.calendar_grid()?.headers)
    }

    fn RowOrColumnMajor(&self) -> windows_core::Result<RowOrColumnMajor> {
        self.access_tree()?;
        Ok(RowOrColumnMajor_RowMajor)
    }
}

#[allow(non_snake_case)]
impl<T: AccessWindow, U: AccessNodeContext> IGridItemProvider_Impl for WindowsProvider_Impl<T, U> {
    fn Row(&self) -> windows_core::Result<i32> {
        Ok(self.cell_position()?.0)
    }

    fn Column(&self) -> windows_core::Result<i32> {
        Ok(self.cell_position()?.1)
    }

    fn RowSpan(&self) -> windows_core::Result<i32> {
        self.access_tree()?;
        Ok(1)
    }

    fn ColumnSpan(&self) -> windows_core::Result<i32> {
        self.access_tree()?;
        Ok(1)
    }

    fn ContainingGrid(&self) -> windows_core::Result<IRawElementProviderSimple> {
        let tree = self.access_tree()?;
        let calendar = calendar_for(&tree, self.node).ok_or_else(element_not_available)?;
        Ok(self.provider_for(calendar))
    }
}

#[allow(non_snake_case)]
impl<T: AccessWindow, U: AccessNodeContext> ITableItemProvider_Impl for WindowsProvider_Impl<T, U> {
    fn GetRowHeaderItems(&self) -> windows_core::Result<*mut SAFEARRAY> {
        self.access_tree()?;
        self.provider_array(&[])
    }

    fn GetColumnHeaderItems(&self) -> windows_core::Result<*mut SAFEARRAY> {
        self.provider_array(self.cell_position()?.2.as_slice())
    }
}

// Exposes methods and properties to support UI Automation client access to controls that act as containers
// for a collection of individual, selectable child items. The children of this control must
// implement ISelectionItemProvider.
impl<T, U> ISelectionProvider_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Retrieves a UI Automation provider for each child element that is selected.
    #[allow(non_snake_case)]
    fn GetSelection(&self) -> windows_core::Result<*mut SAFEARRAY> {
        // A default empty array is returned by UIAutoCore.dll when the provider doesn't supply a value.
        let access_tree = self.access_tree()?;
        let selected_items = selected_items_in_group(&access_tree, self.node)?;
        self.provider_array(&selected_items)
    }

    /// Gets a value that specifies whether the UI Automation provider allows more than one child element to be selected concurrently.
    #[allow(non_snake_case)]
    fn CanSelectMultiple(&self) -> windows_core::Result<BOOL> {
        // This property may be dynamic. For example, in rare cases a control might allow multiple items to
        // be selected on initialization but subsequently allow only single selections to be made.
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        let Some(SelectionData::SelectionGroup(selection_group)) = node.selection_data() else {
            return Err(pattern_not_supported());
        };

        Ok(selection_group.multiple_selectable.into())
    }

    /// Gets a value that specifies whether the UI Automation provider requires at least one child element to be selected.
    #[allow(non_snake_case)]
    fn IsSelectionRequired(&self) -> windows_core::Result<BOOL> {
        // This property can be dynamic. For example, the initial state of a control might not have any
        // items selected by default, meaning that IsSelectionRequired is false. However, after an item
        // is selected, the control must always have at least one item selected.
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        let Some(SelectionData::SelectionGroup(selection_group)) = node.selection_data() else {
            return Err(pattern_not_supported());
        };

        Ok(selection_group.is_mandatory.into())
    }
}

// Exposes methods and properties to support UI Automation client access to individual, selectable
// child controls of containers that implement ISelectionProvider.
impl<T, U> ISelectionItemProvider_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Deselects any selected items and then selects the current element.
    #[allow(non_snake_case)]
    fn Select(&self) -> windows_core::Result<()> {
        // If the current element isn’t selected, this method deselects any selected items and
        // then selects the current element. If the current element is already selected,
        // this method does nothing.
        self.dispatch_selection_action(AccessEvent::Select)
    }

    /// Adds the current element to the collection of selected items.
    #[allow(non_snake_case)]
    fn AddToSelection(&self) -> windows_core::Result<()> {
        // If the result of a call to ISelectionItemProvider::AddToSelection is that a single
        // item is selected, then send an UIA_SelectionItem_ElementSelectedEventId event
        // for that element; otherwise send an UIA_SelectionItem_ElementAddedToSelectionEventId or
        // UIA_SelectionItem_ElementRemovedFromSelectionEventId event as appropriate.
        // Note: This rule does not depend on whether the container allows single or
        // multiple selection, or on what method was used to change the selection.
        // Only the result matters.
        self.dispatch_selection_action(AccessEvent::AddToSelection)
    }

    /// Removes the current element from the collection of selected items.
    #[allow(non_snake_case)]
    fn RemoveFromSelection(&self) -> windows_core::Result<()> {
        // Send an UIA_SelectionItem_ElementRemovedFromSelectionEventId event as appropriate.
        self.dispatch_selection_action(AccessEvent::UnSelect)
    }

    /// Indicates whether an item is selected.
    #[allow(non_snake_case)]
    fn IsSelected(&self) -> windows_core::Result<BOOL> {
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        let Some(SelectionData::SelectionGroupItem(selection_group_item)) = node.selection_data()
        else {
            return Err(pattern_not_supported());
        };

        Ok(selection_group_item.is_selected.into())
    }

    /// Specifies the provider that implements ISelectionProvider and acts as the container for the calling object.
    #[allow(non_snake_case)]
    fn SelectionContainer(&self) -> windows_core::Result<IRawElementProviderSimple> {
        let access_tree = self.access_tree()?;
        let selection_group = find_selection_group(&access_tree, self.node)?;

        Ok(self.provider_for(selection_group))
    }
}

// Provides access to controls that initiate or perform a single, unambiguous action and do not maintain state when activated.
impl<T, U> IInvokeProvider_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Sends a request to activate a control and initiate its single, unambiguous action.
    #[allow(non_snake_case)]
    fn Invoke(&self) -> windows_core::Result<()> {
        // IInvokeProvider::Invoke is an asynchronous call and must return immediately without blocking.
        // Note: This is particularly critical for controls that, directly or indirectly, launch a modal dialog when invoked. Any Microsoft UI Automation client that instigated the event will remain blocked until the modal dialog is closed.
        // IInvokeProvider::Invoke raises the Invoked event after the control has completed its associated action, if possible.
        // The event should be raised before servicing the Invoke request in the following scenarios:
        //   * It is not possible or practical to wait until the action is complete.
        //   * The action requires user interaction.
        //   * The action is time-consuming and will cause the calling client to block for a significant length of time.
        let access_tree = self.enabled_action_target()?;
        access_tree
            .dispatch_access_event(self.node, AccessEvent::Invoke)
            .map_err(|_| element_not_available())?;

        let provider: IRawElementProviderSimple = self.to_interface();
        unsafe { UiaRaiseAutomationEvent(&provider, UIA_Invoke_InvokedEventId) }
    }
}

fn convert_scroll_amount(scroll_amount: ScrollAmount) -> crate::ScrollAmount {
    match scroll_amount {
        ScrollAmount_LargeDecrement => crate::ScrollAmount::LargeDecrement,
        ScrollAmount_SmallDecrement => crate::ScrollAmount::SmallDecrement,
        ScrollAmount_SmallIncrement => crate::ScrollAmount::SmallIncrement,
        ScrollAmount_LargeIncrement => crate::ScrollAmount::LargeIncrement,
        ScrollAmount_NoAmount => crate::ScrollAmount::NoChange,
        _ => unreachable!(),
    }
}

// Provides access to controls that act as scrollable containers for a collection of child objects.
// The children of this control must implement IScrollItemProvider.
impl<T, U> IScrollProvider_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Scrolls the visible region of the content area horizontally and vertically.
    #[allow(non_snake_case)]
    fn Scroll(
        &self,
        horizontal_amount: ScrollAmount,
        vertical_amount: ScrollAmount,
    ) -> windows_core::Result<()> {
        let access_tree = self.access_tree()?;
        let scroll_event = ScrollEvent {
            horizontal: convert_scroll_amount(horizontal_amount),
            vertical: convert_scroll_amount(vertical_amount),
        };
        access_tree
            .dispatch_access_event(self.node, AccessEvent::Scroll(scroll_event))
            .map_err(|_| element_not_available())
    }

    #[allow(non_snake_case)]
    fn SetScrollPercent(
        &self,
        horizontal_percent: f64,
        vertical_percent: f64,
    ) -> windows_core::Result<()> {
        let access_tree = self.access_tree()?;
        let scroll_event = ScrollEvent {
            horizontal: crate::ScrollAmount::GoToPercentage(horizontal_percent),
            vertical: crate::ScrollAmount::GoToPercentage(vertical_percent),
        };
        access_tree
            .dispatch_access_event(self.node, AccessEvent::Scroll(scroll_event))
            .map_err(|_| element_not_available())
    }

    /// Specifies the horizontal scroll position.
    #[allow(non_snake_case)]
    fn HorizontalScrollPercent(&self) -> windows_core::Result<f64> {
        // The horizontal scroll position can be reported as UIA_ScrollPatternNoScroll if no valid
        // position is available; for example, if the window does not have a horizontal scroll bar.
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        match node.scroll_data() {
            ScrollData::ScrollContainer(scroll_container) => Ok(scroll_container
                .horizontal_percentage
                .unwrap_or(UIA_ScrollPatternNoScroll)),
            _ => unreachable!(),
        }
    }

    /// Specifies the vertical scroll position.
    #[allow(non_snake_case)]
    fn VerticalScrollPercent(&self) -> windows_core::Result<f64> {
        // The vertical scroll position can be reported as UIA_ScrollPatternNoScroll if no valid
        // position is available; for example, if the window does not have a vertical scroll bar.
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        match node.scroll_data() {
            ScrollData::ScrollContainer(scroll_container) => Ok(scroll_container
                .vertical_percentage
                .unwrap_or(UIA_ScrollPatternNoScroll)),
            _ => unreachable!(),
        }
    }

    // Specifies the horizontal size of the viewable region.
    #[allow(non_snake_case)]
    fn HorizontalViewSize(&self) -> windows_core::Result<f64> {
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        match node.scroll_data() {
            ScrollData::ScrollContainer(scroll_container) => Ok(scroll_container.horizontal_size),
            _ => unreachable!(),
        }
    }

    /// Specifies the vertical size of the viewable region.
    #[allow(non_snake_case)]
    fn VerticalViewSize(&self) -> windows_core::Result<f64> {
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        match node.scroll_data() {
            ScrollData::ScrollContainer(scroll_container) => Ok(scroll_container.vertical_size),
            _ => unreachable!(),
        }
    }

    /// Indicates whether the control can scroll horizontally.
    #[allow(non_snake_case)]
    fn HorizontallyScrollable(&self) -> windows_core::Result<BOOL> {
        // This property can be dynamic. For example, the content area of the control might not be
        // larger than the current viewable area, meaning IScrollProvider::HorizontallyScrollable is
        // FALSE. However, either resizing the control or adding child items may increase the bounds
        // of the content area beyond the viewable area, meaning IScrollProvider::HorizontallyScrollable is TRUE.
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        match node.scroll_data() {
            ScrollData::ScrollContainer(scroll_container) => {
                Ok(scroll_container.horizontal_percentage.is_some().into())
            }
            _ => unreachable!(),
        }
    }

    /// Indicates whether the control can scroll vertically.
    #[allow(non_snake_case)]
    fn VerticallyScrollable(&self) -> windows_core::Result<BOOL> {
        // This property can be dynamic. For example, the content area of the control might not be
        // larger than the viewable area, meaning IScrollProvider::VerticallyScrollable is FALSE.
        // However, resizing the control or adding child items may increase the bounds of the content
        // area beyond the viewable area, meaning that IScrollProvider::VerticallyScrollable is TRUE.
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        match node.scroll_data() {
            ScrollData::ScrollContainer(scroll_container) => {
                Ok(scroll_container.vertical_percentage.is_some().into())
            }
            _ => unreachable!(),
        }
    }
}

// Provides access to individual child controls of containers that implement IScrollProvider.
impl<T, U> IScrollItemProvider_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Scrolls the content area of a container object in order to display the control within the visible region (viewport) of the container.
    #[allow(non_snake_case)]
    fn ScrollIntoView(&self) -> windows_core::Result<()> {
        // This method will not guarantee the position of the control within the visible region (viewport) of the container.
        let access_tree = self.access_tree()?;
        access_tree
            .dispatch_access_event(self.node, AccessEvent::ScrollIntoView)
            .map_err(|_| element_not_available())
    }
}

// Provides access to a control that visually expands to display content, and collapses to hide content.
impl<T, U> IExpandCollapseProvider_Impl for WindowsProvider_Impl<T, U>
where
    T: AccessWindow,
    U: AccessNodeContext,
{
    /// Displays all child nodes, controls, or content of the control.
    #[allow(non_snake_case)]
    fn Expand(&self) -> windows_core::Result<()> {
        // This is a blocking method that returns after the control has been expanded.
        let access_tree = self.access_tree()?;
        access_tree
            .dispatch_access_event(self.node, AccessEvent::Expand)
            .map_err(|_| element_not_available())
    }

    /// Hides all child nodes, controls, or content of this element.
    #[allow(non_snake_case)]
    fn Collapse(&self) -> windows_core::Result<()> {
        // This is a blocking method that returns after the element has been collapsed.
        let access_tree = self.access_tree()?;
        access_tree
            .dispatch_access_event(self.node, AccessEvent::Collapse)
            .map_err(|_| element_not_available())
    }

    /// Indicates the state, expanded or collapsed, of the control.
    #[allow(non_snake_case)]
    fn ExpandCollapseState(&self) -> windows_core::Result<ExpandCollapseState> {
        let access_tree = self.access_tree()?;
        let node = access_tree
            .get_node(self.node)
            .ok_or_else(element_not_available)?;
        Ok(uia_expansion(node.expanded()))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use raw_window_handle::{HandleError, HasWindowHandle, WindowHandle};
    use windows::Win32::System::Com::COINIT_MULTITHREADED;
    use windows::Win32::System::Ole::{
        SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
        SafeArrayGetVartype,
    };

    #[derive(Clone)]
    struct TestWindow;

    struct SafeArrayGuard(*mut SAFEARRAY);

    impl SafeArrayGuard {
        fn new(array: *mut SAFEARRAY) -> Self {
            assert!(!array.is_null());
            Self(array)
        }
    }

    impl Drop for SafeArrayGuard {
        fn drop(&mut self) {
            let _ = unsafe { SafeArrayDestroy(self.0) };
        }
    }

    fn safe_array_unknown(array: *mut SAFEARRAY, index: i32) -> IUnknown {
        let mut raw: *mut core::ffi::c_void = ptr::null_mut();
        unsafe { SafeArrayGetElement(array, &index, ptr::from_mut(&mut raw).cast()) }.unwrap();
        assert!(!raw.is_null());

        // SAFETY: SafeArrayGetElement returned an owned reference for this VT_UNKNOWN element.
        unsafe { IUnknown::from_raw(raw) }
    }

    fn selection_provider(
        tree: &AccessTree<TestWindow, ()>,
        node: AccessKey,
    ) -> ISelectionProvider {
        WindowsProvider {
            platform: WindowsPlatform::new().state,
            access_tree: tree.downgrade(),
            node,
            text_range: None,
        }
        .into()
    }

    impl HasWindowHandle for TestWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            Err(HandleError::Unavailable)
        }
    }

    #[test]
    fn converts_between_window_and_screen_coordinates() {
        let origin = POINT { x: 100, y: 200 };
        let rect = screen_rect(AccessRect::new(10.5, 20.5, 30.0, 40.0), origin);

        assert_eq!(rect.left, 110.5);
        assert_eq!(rect.top, 220.5);
        assert_eq!(rect.width, 30.0);
        assert_eq!(rect.height, 40.0);
        assert_eq!(window_point(110.5, 220.5, origin), (10.5, 20.5));

        let rect = uia_rect(RECT {
            left: 100,
            top: 200,
            right: 500,
            bottom: 600,
        });
        assert_eq!(rect.left, 100.0);
        assert_eq!(rect.top, 200.0);
        assert_eq!(rect.width, 400.0);
        assert_eq!(rect.height, 400.0);
    }

    #[test]
    fn selection_item_events_follow_the_resulting_selection() {
        fn events(
            previous: &[AccessKey],
            current: &[AccessKey],
        ) -> std::vec::Vec<(AccessKey, UIA_EVENT_ID)> {
            let mut events = std::vec::Vec::new();
            raise_selection_item_events(previous, current, |node, event_id| {
                events.push((node, event_id));
                Ok(())
            })
            .unwrap();
            events
        }

        let tree = AccessTree::<TestWindow, ()>::new();
        let first = tree.insert_node(crate::AccessNode::new(), None);
        let second = tree.insert_node(crate::AccessNode::new(), None);
        let third = tree.insert_node(crate::AccessNode::new(), None);

        assert!(events(&[first], &[first]).is_empty());
        assert_eq!(
            events(&[], &[first]),
            [(first, UIA_SelectionItem_ElementSelectedEventId)]
        );
        assert_eq!(
            events(&[first], &[first, second]),
            [(second, UIA_SelectionItem_ElementAddedToSelectionEventId)]
        );
        assert_eq!(
            events(&[first, second], &[second]),
            [(second, UIA_SelectionItem_ElementSelectedEventId)]
        );
        assert_eq!(
            events(&[first, second], &[second, third]),
            [
                (third, UIA_SelectionItem_ElementAddedToSelectionEventId),
                (first, UIA_SelectionItem_ElementRemovedFromSelectionEventId),
            ]
        );
    }

    #[test]
    fn selection_group_lookup_uses_the_nearest_ancestor() {
        let tree = AccessTree::<TestWindow, ()>::new();
        let mut outer = crate::AccessNode::new();
        outer.set_selection_data(Some(crate::SelectionData::SelectionGroup(
            crate::SelectionGroup::default(),
        )));
        let outer = tree.insert_node(outer, None);

        let mut inner = crate::AccessNode::new();
        inner.set_selection_data(Some(crate::SelectionData::SelectionGroup(
            crate::SelectionGroup::default(),
        )));
        let inner = tree.insert_node(inner, Some(outer));
        let wrapper = tree.insert_node(crate::AccessNode::new(), Some(inner));

        let mut item = crate::AccessNode::new();
        item.set_selection_data(Some(crate::SelectionData::SelectionGroupItem(
            crate::SelectionGroupItem::default(),
        )));
        let item = tree.insert_node(item, Some(wrapper));

        assert_eq!(find_selection_group(&tree, item).unwrap(), inner);
    }

    #[test]
    fn com_initialization_is_balanced_and_idempotent() {
        std::thread::spawn(|| {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .unwrap();

            let platform = WindowsPlatform::new();
            <WindowsPlatform as AccessPlatform<TestWindow, ()>>::register_platform(&platform)
                .unwrap();
            <WindowsPlatform as AccessPlatform<TestWindow, ()>>::register_platform(&platform)
                .unwrap();
            drop(platform);

            unsafe { CoUninitialize() };

            let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok();
            assert!(
                result.is_ok(),
                "COM remained initialized as an STA: {result:?}"
            );
            unsafe { CoUninitialize() };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn checkbox_exposes_the_toggle_pattern_and_checked_state() {
        let tree = AccessTree::<TestWindow, ()>::new();
        let toggle_count = Rc::new(Cell::new(0));
        let mut node = crate::AccessNode::new();
        node.set_role(Role::CheckBox);
        node.set_checked(true);
        let node = tree.insert_node(node, None);
        tree.set_on_access_event({
            let toggle_count = toggle_count.clone();
            move |_, _, event| {
                if matches!(event, AccessEvent::Toggle) {
                    toggle_count.set(toggle_count.get() + 1);
                }
                Ok(())
            }
        });
        let provider: IRawElementProviderSimple = WindowsProvider {
            platform: WindowsPlatform::new().state,
            access_tree: tree.downgrade(),
            node,
            text_range: None,
        }
        .into();

        let pattern = unsafe { provider.GetPatternProvider(UIA_TogglePatternId) }.unwrap();
        let toggle = pattern.cast::<IToggleProvider>().unwrap();

        assert_eq!(unsafe { toggle.ToggleState() }.unwrap(), ToggleState_On);
        unsafe { toggle.Toggle() }.unwrap();
        assert_eq!(toggle_count.get(), 1);
    }

    #[test]
    fn button_exposes_the_invoke_pattern_and_dispatches_invoke_event() {
        let tree = AccessTree::<TestWindow, ()>::new();
        let invoke_count = Rc::new(Cell::new(0));
        let mut node = crate::AccessNode::new();
        node.set_role(Role::Button);
        let node = tree.insert_node(node, None);
        tree.set_on_access_event({
            let invoke_count = invoke_count.clone();
            move |_, _, event| {
                if matches!(event, AccessEvent::Invoke) {
                    invoke_count.set(invoke_count.get() + 1);
                }
                Ok(())
            }
        });
        let provider: IRawElementProviderSimple = WindowsProvider {
            platform: WindowsPlatform::new().state,
            access_tree: tree.downgrade(),
            node,
            text_range: None,
        }
        .into();

        let pattern = unsafe { provider.GetPatternProvider(UIA_InvokePatternId) }.unwrap();
        let invoke = pattern.cast::<IInvokeProvider>().unwrap();

        unsafe { invoke.Invoke() }.unwrap();
        assert_eq!(invoke_count.get(), 1);
    }

    #[test]
    fn selection_provider_reports_whether_selection_is_required() {
        for is_mandatory in [false, true] {
            let tree = AccessTree::<TestWindow, ()>::new();
            let mut node = crate::AccessNode::new();
            node.set_selection_data(Some(crate::SelectionData::SelectionGroup(
                crate::SelectionGroup {
                    is_mandatory,
                    ..Default::default()
                },
            )));
            let node = tree.insert_node(node, None);
            let provider: ISelectionProvider = WindowsProvider {
                platform: WindowsPlatform::new().state,
                access_tree: tree.downgrade(),
                node,
                text_range: None,
            }
            .into();

            let simple = provider.cast::<IRawElementProviderSimple>().unwrap();
            let pattern = unsafe { simple.GetPatternProvider(UIA_SelectionPatternId) }.unwrap();
            pattern.cast::<ISelectionProvider>().unwrap();

            assert_eq!(
                unsafe { provider.IsSelectionRequired() }.unwrap(),
                BOOL::from(is_mandatory)
            );
        }

        let tree = AccessTree::<TestWindow, ()>::new();
        let node = tree.insert_node(crate::AccessNode::new(), None);
        let provider: ISelectionProvider = WindowsProvider {
            platform: WindowsPlatform::new().state,
            access_tree: tree.downgrade(),
            node,
            text_range: None,
        }
        .into();

        let error = unsafe { provider.IsSelectionRequired() }.unwrap_err();
        assert_eq!(
            error.code(),
            windows_core::HRESULT(UIA_E_NOTSUPPORTED as i32)
        );
    }

    #[test]
    fn selection_provider_returns_selected_children() {
        let tree = AccessTree::<TestWindow, ()>::new();
        let mut container = crate::AccessNode::new();
        container.set_selection_data(Some(crate::SelectionData::SelectionGroup(
            crate::SelectionGroup::default(),
        )));
        let container = tree.insert_node(container, None);

        let mut first = crate::AccessNode::new();
        first.set_role(Role::RadioButton);
        first.set_selection_data(Some(crate::SelectionData::SelectionGroupItem(
            crate::SelectionGroupItem { is_selected: true },
        )));
        tree.insert_node(first, Some(container));

        let mut omitted = crate::AccessNode::new();
        omitted.set_role(Role::CheckBox);
        omitted.set_selection_data(Some(crate::SelectionData::SelectionGroupItem(
            crate::SelectionGroupItem::default(),
        )));
        tree.insert_node(omitted, Some(container));

        let wrapper = tree.insert_node(crate::AccessNode::new(), Some(container));
        let mut last = crate::AccessNode::new();
        last.set_role(Role::ListItem);
        last.set_selection_data(Some(crate::SelectionData::SelectionGroupItem(
            crate::SelectionGroupItem { is_selected: true },
        )));
        tree.insert_node(last, Some(wrapper));

        let mut nested_group = crate::AccessNode::new();
        nested_group.set_selection_data(Some(crate::SelectionData::SelectionGroup(
            crate::SelectionGroup::default(),
        )));
        let nested_group = tree.insert_node(nested_group, Some(container));
        let mut nested_item = crate::AccessNode::new();
        nested_item.set_role(Role::Button);
        nested_item.set_selection_data(Some(crate::SelectionData::SelectionGroupItem(
            crate::SelectionGroupItem { is_selected: true },
        )));
        tree.insert_node(nested_item, Some(nested_group));

        let provider = selection_provider(&tree, container);
        let array = SafeArrayGuard::new(unsafe { provider.GetSelection() }.unwrap());

        assert_eq!(unsafe { SafeArrayGetDim(array.0) }, 1);
        assert_eq!(unsafe { SafeArrayGetVartype(array.0) }.unwrap(), VT_UNKNOWN);
        assert_eq!(unsafe { SafeArrayGetLBound(array.0, 1) }.unwrap(), 0);
        assert_eq!(unsafe { SafeArrayGetUBound(array.0, 1) }.unwrap(), 1);

        let selected_control_types: std::vec::Vec<i32> = (0..2)
            .map(|index| {
                let selected = safe_array_unknown(array.0, index)
                    .cast::<IRawElementProviderSimple>()
                    .unwrap();
                let control_type =
                    unsafe { selected.GetPropertyValue(UIA_ControlTypePropertyId) }.unwrap();
                i32::try_from(&control_type).unwrap()
            })
            .collect();

        assert_eq!(
            selected_control_types,
            [UIA_RadioButtonControlTypeId.0, UIA_ListItemControlTypeId.0]
        );
    }

    #[test]
    fn selection_provider_returns_an_empty_array_when_nothing_is_selected() {
        let tree = AccessTree::<TestWindow, ()>::new();
        let mut node = crate::AccessNode::new();
        node.set_selection_data(Some(crate::SelectionData::SelectionGroup(
            crate::SelectionGroup::default(),
        )));
        let node = tree.insert_node(node, None);
        let provider = selection_provider(&tree, node);

        let array = SafeArrayGuard::new(unsafe { provider.GetSelection() }.unwrap());

        assert_eq!(unsafe { SafeArrayGetDim(array.0) }, 1);
        assert_eq!(unsafe { SafeArrayGetVartype(array.0) }.unwrap(), VT_UNKNOWN);
        assert_eq!(unsafe { SafeArrayGetLBound(array.0, 1) }.unwrap(), 0);
        assert_eq!(unsafe { SafeArrayGetUBound(array.0, 1) }.unwrap(), -1);
    }

    #[test]
    fn selection_item_provider_reports_its_selection_data() {
        for is_selected in [false, true] {
            let tree = AccessTree::<TestWindow, ()>::new();
            let select_count = Rc::new(Cell::new(0));
            let add_to_selection_count = Rc::new(Cell::new(0));
            let unselect_count = Rc::new(Cell::new(0));
            let mut selection_group = crate::AccessNode::new();
            selection_group.set_selection_data(Some(crate::SelectionData::SelectionGroup(
                crate::SelectionGroup::default(),
            )));
            let selection_group = tree.insert_node(selection_group, None);
            let mut node = crate::AccessNode::new();
            node.set_role(Role::RadioButton);
            node.set_checked(!is_selected);
            node.set_selection_data(Some(crate::SelectionData::SelectionGroupItem(
                crate::SelectionGroupItem { is_selected },
            )));
            let wrapper = tree.insert_node(crate::AccessNode::new(), Some(selection_group));
            let node = tree.insert_node(node, Some(wrapper));
            tree.set_on_access_event({
                let select_count = select_count.clone();
                let add_to_selection_count = add_to_selection_count.clone();
                let unselect_count = unselect_count.clone();
                move |_, _, event| {
                    match event {
                        AccessEvent::Select => select_count.set(select_count.get() + 1),
                        AccessEvent::AddToSelection => {
                            add_to_selection_count.set(add_to_selection_count.get() + 1);
                        }
                        AccessEvent::UnSelect => {
                            unselect_count.set(unselect_count.get() + 1);
                        }
                        _ => {}
                    }
                    Ok(())
                }
            });
            let provider: ISelectionItemProvider = WindowsProvider {
                platform: WindowsPlatform::new().state,
                access_tree: tree.downgrade(),
                node,
                text_range: None,
            }
            .into();

            assert_eq!(
                unsafe { provider.IsSelected() }.unwrap(),
                BOOL::from(is_selected)
            );
            unsafe { provider.Select() }.unwrap();
            assert_eq!(select_count.get(), 1);
            unsafe { provider.AddToSelection() }.unwrap();
            assert_eq!(add_to_selection_count.get(), 1);
            unsafe { provider.RemoveFromSelection() }.unwrap();
            assert_eq!(unselect_count.get(), 1);

            let selection_container = unsafe { provider.SelectionContainer() }.unwrap();
            let selection_pattern =
                unsafe { selection_container.GetPatternProvider(UIA_SelectionPatternId) }.unwrap();
            selection_pattern.cast::<ISelectionProvider>().unwrap();

            let simple = provider.cast::<IRawElementProviderSimple>().unwrap();
            let pattern = unsafe { simple.GetPatternProvider(UIA_SelectionItemPatternId) }.unwrap();
            pattern.cast::<ISelectionItemProvider>().unwrap();

            let property =
                unsafe { simple.GetPropertyValue(UIA_SelectionItemIsSelectedPropertyId) }.unwrap();
            assert_eq!(bool::try_from(&property).unwrap(), is_selected);
        }
    }

    #[test]
    fn text_provider_reports_the_configured_selection_support() {
        let selections = [
            (
                crate::text::SupportedTextSelection::None,
                SupportedTextSelection_None,
            ),
            (
                crate::text::SupportedTextSelection::Single,
                SupportedTextSelection_Single,
            ),
            (
                crate::text::SupportedTextSelection::Multiple,
                SupportedTextSelection_Multiple,
            ),
        ];

        for (selection, expected) in selections {
            let tree = AccessTree::<TestWindow, ()>::new();
            let mut node = crate::AccessNode::new();
            node.set_role(Role::Label);
            node.set_text_supported_text_selection(selection);
            let node = tree.insert_node(node, None);
            let provider: IRawElementProviderSimple = WindowsProvider {
                platform: WindowsPlatform::new().state,
                access_tree: tree.downgrade(),
                node,
                text_range: None,
            }
            .into();

            let pattern = unsafe { provider.GetPatternProvider(UIA_TextPatternId) }.unwrap();
            let text = pattern.cast::<ITextProvider>().unwrap();

            assert_eq!(unsafe { text.SupportedTextSelection() }.unwrap(), expected);
        }
    }

    #[test]
    fn cloning_a_text_range_returns_an_independent_provider() {
        let tree = AccessTree::<TestWindow, ()>::new();
        let node = tree.insert_node(crate::AccessNode::new(), None);
        let range: ITextRangeProvider = WindowsProvider {
            platform: WindowsPlatform::new().state,
            access_tree: tree.downgrade(),
            node,
            text_range: None,
        }
        .into();

        let cloned = unsafe { range.Clone() }.unwrap();

        assert_ne!(range.as_raw(), cloned.as_raw());
    }

    #[test]
    fn subclass_data_and_providers_do_not_retain_the_tree() {
        let tree = AccessTree::<TestWindow, ()>::new();
        let root = tree.insert_node(crate::AccessNode::new(), None);
        let platform = WindowsPlatform::new().state;
        let subclass_data = SubclassData {
            platform: platform.clone(),
            access_tree: tree.downgrade(),
            root,
        };
        let provider: IRawElementProviderSimple = WindowsProvider {
            platform,
            access_tree: tree.downgrade(),
            node: root,
            text_range: None,
        }
        .into();

        drop(tree);

        assert!(subclass_data.access_tree.upgrade().is_none());
        let Err(error) = (unsafe { provider.GetPropertyValue(UIA_NamePropertyId) }) else {
            panic!("provider retained the accessibility tree");
        };
        assert_eq!(
            error.code(),
            windows_core::HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)
        );
    }
}
