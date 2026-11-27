// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {ContentRegistry} from "../src/ContentRegistry.sol";
import {DisputeManager} from "../src/DisputeManager.sol";
import {DistributionEscrow} from "../src/DistributionEscrow.sol";
import {GrowlPayments} from "../src/GrowlPayments.sol";
import {IERC20} from "../src/IERC20.sol";
import {LicenseManager} from "../src/LicenseManager.sol";
import {PurchaseManager} from "../src/PurchaseManager.sol";

contract MockUSDC is IERC20 {
    mapping(address => uint256) public balanceOf;
    mapping(address => mapping(address => uint256)) public allowance;

    function mint(address to, uint256 amount) external {
        balanceOf[to] += amount;
    }

    function approve(address spender, uint256 amount) external {
        allowance[msg.sender][spender] = amount;
    }

    function transferFrom(address from, address to, uint256 amount) external returns (bool) {
        require(balanceOf[from] >= amount && allowance[from][msg.sender] >= amount, "funds");
        balanceOf[from] -= amount;
        allowance[from][msg.sender] -= amount;
        balanceOf[to] += amount;
        return true;
    }

    function transfer(address to, uint256 amount) external returns (bool) {
        require(balanceOf[msg.sender] >= amount, "funds");
        balanceOf[msg.sender] -= amount;
        balanceOf[to] += amount;
        return true;
    }
}

interface Vm {
    function prank(address sender) external;
    function expectRevert(bytes4 selector) external;
    function warp(uint256 timestamp) external;
}

contract GrowlPaymentsTest {
    Vm private constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));
    bytes32 private constant PRODUCT = bytes32(uint256(42));
    uint256 private constant PRICE = 100_000_000;
    uint256 private constant REWARD = 1_000_000;

    struct System {
        MockUSDC token;
        ContentRegistry registry;
        LicenseManager licenses;
        DistributionEscrow escrow;
        GrowlPayments payments;
        DisputeManager disputes;
        address author;
        address verifier;
        address arbitrator;
        address seeder;
    }

    function _setup() private returns (System memory system) {
        system.token = new MockUSDC();
        system.registry = new ContentRegistry();
        system.licenses = new LicenseManager();
        system.escrow = new DistributionEscrow(address(system.token), 3 days);
        system.author = address(0x5555);
        system.verifier = address(0x6666);
        system.arbitrator = address(0x7777);
        system.seeder = address(0x8888);
        system.payments = new GrowlPayments(
            address(system.token), address(system.registry), address(system.licenses),
            address(system.escrow), system.verifier
        );
        system.disputes = new DisputeManager(
            address(system.payments), address(system.escrow), address(system.licenses),
            system.arbitrator, 7 days
        );
        system.licenses.setPurchaseManager(address(system.payments));
        system.licenses.setDisputeManager(address(system.disputes));
        system.escrow.setPurchaseManager(address(system.payments));
        system.escrow.setDisputeManager(address(system.disputes));
        vm.prank(system.author);
        system.registry.registerProduct(PRODUCT, bytes32("metadata"), PRICE, REWARD);
        system.token.mint(address(this), 1_000_000_000);
        system.token.approve(address(system.payments), type(uint256).max);
    }

    function _pay(System memory system, bytes32 purchaseId) private {
        system.payments.pay(purchaseId, PRODUCT, system.author, PRICE, uint64(block.timestamp + 900));
    }

    function _confirm(
        System memory system,
        bytes32 purchaseId,
        bytes32[] memory chunks
    ) private {
        vm.prank(system.verifier);
        system.payments.confirmTransfer(purchaseId, system.seeder, chunks);
    }

    function _chunks(uint256 from, uint256 count) private pure returns (bytes32[] memory chunks) {
        chunks = new bytes32[](count);
        for (uint256 i; i < count; ++i) chunks[i] = bytes32(from + i);
    }

    function testPurchaseSplitLicenseAndIndependentBudgets() public {
        System memory system = _setup();
        bytes32 first = bytes32(uint256(1));
        bytes32 second = bytes32(uint256(2));
        _pay(system, first);
        _pay(system, second);

        require(system.token.balanceOf(system.author) == 180_000_000, "two author shares");
        require(system.token.balanceOf(address(system.escrow)) == 20_000_000, "two budgets");
        require(system.token.balanceOf(address(system.payments)) == 0, "no shared pool");
        require(system.escrow.availableBudget(first) == 10_000_000, "first budget");
        require(system.escrow.availableBudget(second) == 10_000_000, "second budget");
        require(system.licenses.verifyLicense(first, address(this), PRODUCT), "license active");

        GrowlPayments.Purchase memory purchase = system.payments.getPurchase(first);
        require(purchase.authorShare == 90_000_000, "90 percent");
        require(purchase.distributionBudget == 10_000_000, "10 percent");
        _confirm(system, first, _chunks(1, 2));
        require(system.escrow.availableBudget(first) == 8_000_000, "first allocated");
        require(system.escrow.availableBudget(second) == 10_000_000, "second isolated");
    }

    function testOnlyUniqueChunksConsumeBudgetAndClaimAfterChallenge() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        _pay(system, id);
        bytes32[] memory initial = new bytes32[](3);
        initial[0] = bytes32(uint256(1));
        initial[1] = bytes32(uint256(2));
        initial[2] = bytes32(uint256(2));
        _confirm(system, id, initial);
        _confirm(system, id, _chunks(2, 2));
        _confirm(system, id, _chunks(1, 3));

        (uint256 total, uint256 allocated, uint256 paid,,) = system.escrow.budgets(id);
        require(total == 10_000_000 && allocated == 3_000_000 && paid == 0, "unique only");
        vm.expectRevert(DistributionEscrow.RewardNotClaimable.selector);
        system.escrow.claim(id, system.seeder);
        vm.warp(block.timestamp + 3 days);
        system.escrow.claim(id, system.seeder);
        require(system.token.balanceOf(system.seeder) == 3_000_000, "seeder paid");
        require(system.escrow.pendingReward(id, system.seeder) == 0, "nothing pending");
        vm.expectRevert(DistributionEscrow.RewardNotFound.selector);
        system.escrow.claim(id, system.seeder);
    }

    function testBudgetCannotBeExceededOrShared() public {
        System memory system = _setup();
        bytes32 first = bytes32(uint256(1));
        bytes32 second = bytes32(uint256(2));
        _pay(system, first);
        _pay(system, second);
        vm.prank(system.verifier);
        vm.expectRevert(DistributionEscrow.BudgetExceeded.selector);
        system.payments.confirmTransfer(first, system.seeder, _chunks(1, 11));

        _confirm(system, first, _chunks(1, 10));
        _confirm(system, second, _chunks(1, 10));
        require(system.escrow.availableBudget(first) == 0, "first exhausted");
        require(system.escrow.availableBudget(second) == 0, "second independent");
    }

    function testSeederDisputeCancelsOnlyPendingReward() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        _pay(system, id);
        _confirm(system, id, _chunks(1, 3));
        uint256 disputeId = system.disputes.openDispute(id, system.seeder, bytes32("evidence"));
        vm.expectRevert(DistributionEscrow.PurchaseFrozenError.selector);
        system.escrow.claim(id, system.seeder);

        vm.prank(system.arbitrator);
        system.disputes.resolveDispute(disputeId, true);
        require(system.token.balanceOf(address(this)) == 903_000_000, "pending refunded");
        require(system.token.balanceOf(system.seeder) == 0, "cancelled seeder");
        require(system.escrow.pendingReward(id, system.seeder) == 0, "reward cancelled");
        require(system.escrow.availableBudget(id) == 7_000_000, "other chunks remain payable");
        require(system.licenses.verifyLicense(id, address(this), PRODUCT), "license unaffected");
    }

    function testPurchaseDisputeRefundsUnspentAndControlsLicense() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        _pay(system, id);
        _confirm(system, id, _chunks(1, 3));

        uint256 rejected = system.disputes.openDispute(id, address(0), bytes32("first"));
        require(!system.licenses.verifyLicense(id, address(this), PRODUCT), "license frozen");
        vm.prank(system.arbitrator);
        system.disputes.resolveDispute(rejected, false);
        require(system.licenses.verifyLicense(id, address(this), PRODUCT), "license restored");

        uint256 upheld = system.disputes.openDispute(id, address(0), bytes32("second"));
        vm.prank(system.arbitrator);
        system.disputes.resolveDispute(upheld, true);
        require(system.token.balanceOf(address(this)) == 907_000_000, "unspent refunded");
        (,, uint256 paid, uint256 refunded,) = system.escrow.budgets(id);
        require(paid == 0 && refunded == 7_000_000, "accounting");
        require(system.escrow.availableBudget(id) == 0, "fully accounted");
        require(!system.licenses.verifyLicense(id, address(this), PRODUCT), "license revoked");

        vm.warp(block.timestamp + 3 days);
        system.escrow.claim(id, system.seeder);
        require(system.token.balanceOf(system.seeder) == 3_000_000, "confirmed reward preserved");
    }

    function testRegistryTermsAndRolesAreEnforced() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        vm.expectRevert(bytes4(keccak256("PriceMismatch()")));
        system.payments.pay(id, PRODUCT, system.author, PRICE - 1, uint64(block.timestamp + 900));
        vm.expectRevert(bytes4(keccak256("SellerMismatch()")));
        system.payments.pay(id, PRODUCT, address(0x9999), PRICE, uint64(block.timestamp + 900));
        vm.expectRevert(bytes4(keccak256("NotTransferVerifier()")));
        system.payments.confirmTransfer(id, system.seeder, _chunks(1, 1));
    }

    function testBatchConfirmAndClaimNeverPaysAChunkToTwoSeeders() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        address otherSeeder = address(0x9999);
        _pay(system, id);

        PurchaseManager.TransferItem[] memory items = new PurchaseManager.TransferItem[](2);
        items[0] = PurchaseManager.TransferItem({
            purchaseId: id, seeder: system.seeder, chunkHashes: _chunks(1, 2)
        });
        bytes32[] memory overlapping = new bytes32[](2);
        overlapping[0] = bytes32(uint256(2));
        overlapping[1] = bytes32(uint256(3));
        items[1] = PurchaseManager.TransferItem({
            purchaseId: id, seeder: otherSeeder, chunkHashes: overlapping
        });
        vm.prank(system.verifier);
        system.payments.confirmTransfersBatch(items);

        require(system.escrow.pendingReward(id, system.seeder) == 2_000_000, "first unique chunks");
        require(system.escrow.pendingReward(id, otherSeeder) == 1_000_000, "overlap ignored");
        require(system.escrow.availableBudget(id) == 7_000_000, "only three chunks allocated");
        require(system.escrow.confirmedChunks(id, bytes32(uint256(2))), "global chunk marker");

        vm.warp(block.timestamp + 3 days);
        bytes32[] memory purchaseIds = new bytes32[](2);
        address[] memory seeders = new address[](2);
        purchaseIds[0] = id;
        purchaseIds[1] = id;
        seeders[0] = system.seeder;
        seeders[1] = otherSeeder;
        system.escrow.claimBatch(purchaseIds, seeders);
        require(system.token.balanceOf(system.seeder) == 2_000_000, "first batch payout");
        require(system.token.balanceOf(otherSeeder) == 1_000_000, "second batch payout");
    }
}
