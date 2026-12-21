//! Shared integration-test executable. Tier selection uses the module names.

mod cli_support;
mod common;
mod compressor_options;
mod compressor_options_layers;

#[cfg(feature = "ffi")]
mod c_header_layout;
#[cfg(feature = "ffi")]
mod capi_basic;
#[cfg(feature = "ffi")]
mod capi_read;
mod ci_profile;
mod cli;
mod cli_dispatch;
mod cli_docs;
mod cli_export_kernel;
mod cli_export_tree_kernel;
mod cli_fs_kernel;
mod cli_fs_oracle;
mod cli_import;
mod cli_listing;
mod cli_listing_images;
mod cli_ls_recursive_kernel;
mod cli_output_hard_link;
mod cli_output_source;
mod cli_stat_kernel;
mod cli_xattr_kernel;
mod data;
mod data_cache;
mod data_kernel;
#[cfg(feature = "ffi")]
mod device_oracle;
#[cfg(feature = "ffi")]
mod export_oracle;
mod ffi_is_opt_in;
mod indirect;
mod indirect_oracle;
mod kernel_readback;
mod large_files;
mod layers_conformance;
mod layers_kernel;
mod meta_cache;
mod metatable_oracle;
#[cfg(feature = "ffi")]
mod name_length_oracle;
mod old_api_compat;
mod oracle_compat;
mod read_path_cost;
#[cfg(feature = "ffi")]
mod readlink_oracle;
mod records;
mod records_kernel;
mod release_attestation;
mod roundtrip;
mod salvage;
mod salvage_intact_kernel;
mod salvage_kernel;
mod salvage_partial_layers;
mod salvage_read;
mod salvage_read_kernel;
mod stress;
mod test_contract;
mod volume;
mod volume_kernel;
#[cfg(feature = "ffi")]
mod xattr_oracle;
