use super::codec::SoapValue;
use indexmap::IndexMap;

pub(super) const MAX_RANK: usize = 256;

pub(super) enum ArraySize {
    Soap11(usize),
    Soap12(Vec<usize>),
    CountWithoutItems,
}

impl ArraySize {
    pub(super) fn rank(&self) -> usize {
        match self {
            Self::Soap11(rank) => *rank,
            Self::Soap12(dimensions) => dimensions.len(),
            Self::CountWithoutItems => 1,
        }
    }
}

pub(super) fn layout(
    items: Vec<SoapValue>,
    size: &ArraySize,
) -> Result<(Vec<usize>, Vec<Option<SoapValue>>), String> {
    if size.rank() > MAX_RANK {
        return Err(array_size_error());
    }
    let dimensions = match size {
        ArraySize::Soap11(rank) => {
            let mut dimensions = vec![items.len()];
            let mut row = items.as_slice();
            for _ in 1..*rank {
                row = row.first().and_then(nested_row).unwrap_or_default();
                dimensions.push(row.len());
            }
            dimensions
        }
        ArraySize::Soap12(dims) => {
            let mut dimensions = dims.clone();
            let outer = dimensions.first_mut().ok_or_else(array_size_error)?;
            if *outer == 0 {
                *outer = items.len();
            }
            dimensions
        }
        ArraySize::CountWithoutItems => return Ok((vec![items.len()], Vec::new())),
    };
    if dimensions.contains(&0) {
        return Ok((dimensions, Vec::new()));
    }
    let count = dimensions
        .iter()
        .try_fold(1usize, |size, &extent| size.checked_mul(extent))
        .ok_or_else(array_size_error)?;
    let mut slots = Vec::new();
    slots
        .try_reserve_exact(count)
        .map_err(|_| array_size_error())?;
    flatten(items, &dimensions, &mut slots);
    Ok((dimensions, slots))
}

fn array_size_error() -> String {
    "SOAP-ERROR: Encoding: invalid array size".into()
}

fn nested_row(value: &SoapValue) -> Option<&[SoapValue]> {
    match value {
        SoapValue::Array(row) => Some(row),
        _ => None,
    }
}

fn flatten(row: Vec<SoapValue>, dimensions: &[usize], slots: &mut Vec<Option<SoapValue>>) {
    let Some((&extent, inner)) = dimensions.split_first() else {
        return;
    };
    let values = row
        .into_iter()
        .map(Some)
        .chain(std::iter::repeat_with(|| None))
        .take(extent);
    if inner.is_empty() {
        slots.extend(values);
    } else {
        for value in values {
            let row = match value {
                Some(SoapValue::Array(row)) => row,
                _ => Vec::new(),
            };
            flatten(row, inner, slots);
        }
    }
}

pub(super) fn soap11_type(value: &str) -> Option<(&str, &str)> {
    value.trim().strip_suffix(']')?.rsplit_once('[')
}

/// SOAP 1.1 array extents are signed 32-bit, matching `soap_array_position_add_digit`.
pub(super) fn soap11_extent(extent: &str) -> Result<usize, String> {
    let extent = extent.trim();
    if extent.is_empty() {
        return Ok(0);
    }
    match extent.parse::<i32>() {
        Ok(value) if value >= 0 => Ok(value as usize),
        Ok(_) => Ok(0),
        Err(error) if error.kind() == &std::num::IntErrorKind::PosOverflow => Err(index_error()),
        Err(_) => Ok(0),
    }
}

pub(super) fn soap12_dimensions(value: &str) -> Result<Vec<usize>, &'static str> {
    let mut dimensions = Vec::new();
    for mut extent in value
        .split(|c: char| !c.is_ascii_digit() && c != '*')
        .filter(|part| !part.is_empty())
    {
        if dimensions.is_empty()
            && let Some(remainder) = extent.strip_prefix('*')
        {
            dimensions.push(0);
            extent = remainder;
        }
        if extent.contains('*') {
            return Err("SOAP-ERROR: Encoding: '*' may only be first arraySize value in list");
        }
        if !extent.is_empty() {
            let size = extent
                .parse::<i32>()
                .map_err(|_| "SOAP-ERROR: Encoding: array index out of range")?;
            dimensions.push(size as usize);
        }
    }
    Ok(dimensions)
}

pub(super) fn rebuild(dimensions: &[usize], flat: Vec<SoapValue>) -> SoapValue {
    let Some((_, inner)) = dimensions.split_first() else {
        return SoapValue::Array(flat);
    };
    if inner.is_empty() {
        return SoapValue::Array(flat);
    }
    // Only materialize rows and cells actually sent on the wire.
    let width = inner.iter().fold(1usize, |width, extent| {
        width.saturating_mul((*extent).max(1))
    });
    let mut flat = flat.into_iter();
    let mut rows = Vec::new();
    while flat.len() > 0 {
        rows.push(rebuild(inner, flat.by_ref().take(width).collect()));
    }
    SoapValue::Array(rows)
}

pub(super) fn rebuild_positioned<'a>(
    dimensions: &[usize],
    offset: Option<&str>,
    items: impl IntoIterator<Item = (Option<&'a str>, SoapValue)>,
) -> Result<SoapValue, String> {
    let dimensions = if dimensions.is_empty() {
        &[0]
    } else {
        dimensions
    };
    let mut position = vec![0; dimensions.len()];
    if let Some(offset) = offset {
        read_position(offset, &mut position)?;
    }
    let mut array = IndexMap::new();
    for (coordinate, value) in items {
        if let Some(coordinate) = coordinate {
            read_position(coordinate, &mut position)?;
        }
        insert_at(&mut array, &position, value);
        for (axis, (coordinate, extent)) in position.iter_mut().zip(dimensions).enumerate().rev() {
            *coordinate = coordinate.checked_add(1).ok_or_else(index_error)?;
            if (*coordinate as usize) < *extent || axis == 0 {
                break;
            }
            *coordinate = 0;
        }
    }
    Ok(finish_array(array))
}

fn read_position(value: &str, position: &mut [i32]) -> Result<(), String> {
    position.fill(0);
    let value = value.rsplit_once('[').map_or(value, |(_, value)| value);
    let value = value.split_once(']').map_or(value, |(value, _)| value);
    for (coordinate, value) in position.iter_mut().zip(value.split(',')) {
        let value = value.trim();
        if !value.is_empty() {
            *coordinate = value.parse().map_err(|_| index_error())?;
        }
    }
    Ok(())
}

fn index_error() -> String {
    "SOAP-ERROR: Encoding: array index out of range".into()
}

enum Cell {
    Value(SoapValue),
    Row(IndexMap<i32, Cell>),
}

fn insert_at(array: &mut IndexMap<i32, Cell>, position: &[i32], value: SoapValue) {
    let (&first, remaining) = position.split_first().unwrap();
    if remaining.is_empty() {
        array.insert(first, Cell::Value(value));
    } else {
        let cell = array
            .entry(first)
            .or_insert_with(|| Cell::Row(IndexMap::new()));
        if let Cell::Row(row) = cell {
            insert_at(row, remaining, value);
        }
    }
}

fn finish_array(array: IndexMap<i32, Cell>) -> SoapValue {
    let is_list = array.keys().copied().eq(0..array.len() as i32);
    let values = array.into_iter().map(|(index, cell)| {
        let value = match cell {
            Cell::Value(value) => value,
            Cell::Row(row) => finish_array(row),
        };
        (i64::from(index), value)
    });
    if is_list {
        SoapValue::Array(values.map(|(_, value)| value).collect())
    } else {
        SoapValue::SparseArray(values.collect())
    }
}
