// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

/// @notice Canonical product identifiers, authors and purchase terms.
contract ContentRegistry {
    struct Product {
        address author;
        uint256 price;
        bytes32 metadataHash;
        bool active;
        uint64 contentSize;
        uint64 contentVersion;
    }

    mapping(bytes32 => Product) public products;

    event ProductRegistered(
        bytes32 indexed productId,
        address indexed author,
        uint256 price,
        uint64 contentSize,
        uint64 contentVersion,
        bytes32 metadataHash
    );
    event ProductUpdated(
        bytes32 indexed productId,
        uint256 price,
        uint64 contentSize,
        uint64 contentVersion,
        bytes32 metadataHash,
        bool active
    );

    error ZeroAddress();
    error ZeroAmount();
    error ProductAlreadyExists();
    error ProductNotFound();
    error NotAuthor();

    function registerProduct(
        bytes32 productId,
        bytes32 metadataHash,
        uint256 price,
        uint64 contentSize,
        uint64 contentVersion
    ) external {
        if (products[productId].author != address(0)) revert ProductAlreadyExists();
        if (price == 0 || contentSize == 0) revert ZeroAmount();
        products[productId] = Product({
            author: msg.sender,
            price: price,
            metadataHash: metadataHash,
            active: true,
            contentSize: contentSize,
            contentVersion: contentVersion
        });
        emit ProductRegistered(productId, msg.sender, price, contentSize, contentVersion, metadataHash);
    }

    function updateProduct(
        bytes32 productId,
        uint256 price,
        uint64 contentSize,
        uint64 contentVersion,
        bytes32 metadataHash,
        bool active
    ) external {
        Product storage product = products[productId];
        if (product.author == address(0)) revert ProductNotFound();
        if (msg.sender != product.author) revert NotAuthor();
        if (price == 0 || contentSize == 0) revert ZeroAmount();
        product.price = price;
        product.contentSize = contentSize;
        product.contentVersion = contentVersion;
        product.metadataHash = metadataHash;
        product.active = active;
        emit ProductUpdated(productId, price, contentSize, contentVersion, metadataHash, active);
    }

    function getProduct(bytes32 productId) external view returns (Product memory) {
        return products[productId];
    }
}
